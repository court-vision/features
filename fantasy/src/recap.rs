//! The draft recap: what a finished draft was worth, seat by seat (step 5b of the "Facts in Python,
//! processing in Rust" plan; the backend's `services/draft_recap.build_recap` over the ladder of
//! `DraftBoardService.rank_pool`, ported).
//!
//! The backend sends the room's board facts as it does for the board (`DraftRequest`: the league,
//! the pool, ESPN's list with each player's auction value) and the picks as recorded. For a room
//! drafted in season that list is the one ESPN had that day, not the preseason's. This
//! module values the pool on the same ladder the board uses (`draft::build_pool`), so a recap and
//! its room can never disagree about what a player was worth, and answers three questions:
//!
//! - **What was each pick worth?** Its value over the player the board ranked at that pick number,
//!   and its place against both boards: ours and ESPN's. ESPN's pricing of the same pick is worked
//!   out for every room (its auction value over the value of the player ESPN ranked at that pick,
//!   or over the bid in an auction).
//! - **Who drafted well?** Seats are graded A to F on the sum of one quantity (`graded_by`),
//!   ranked against the other seats in the room. A pick that quantity can't price is left out of
//!   the sum, never charged as a loss.
//! - **Who is projected to win what?** A category league: each seat's z-sum by category ranked
//!   into roto points, and the head-to-head line those sums imply. A points league: season value.
//!
//! Ties take the average of the positions they occupy everywhere here. Nothing drops a pick: one
//! whose player nothing values is carried with no value and counted in `unscored`. Pure.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use engine::pyfloat;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::draft::{bad, build_pool, check, format_of, DraftRequest, Live, PersonIn, MAX_PICKS, MAX_TEAMS};
use crate::valuation::Format;
use crate::{round, Refused};

/// Relative letters, worst last: a four-seat league tops out at D.
const GRADE_CURVE: [&str; 5] = ["A", "B", "C", "D", "F"];
const VALUE_DECIMALS: usize = 2;
const Z_DECIMALS: usize = 3;

fn cv() -> String {
    "cv".into()
}

fn snake() -> String {
    "snake".into()
}

/// One recorded pick.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[schemars(rename = "RecapPickIn")]
pub struct PickIn {
    pub overall_pick: i64,
    /// The seat that made it; None in a room that never learned its pick order.
    #[serde(default)]
    pub slot: Option<i64>,
    #[serde(default)]
    pub by_me: bool,
    /// None for a pick whose player never resolved.
    #[serde(default)]
    pub player_id: Option<i64>,
    #[serde(default)]
    pub espn_team_id: Option<i64>,
    /// What an auction paid.
    #[serde(default)]
    pub bid: Option<f64>,
}

/// `POST /v1/draft/recap`.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct RecapRequest {
    /// The room's facts as its board reads them; `room.my_slot` is my seat.
    pub board: DraftRequest,
    pub picks: Vec<PickIn>,
    /// snake | auction: an auction's pick number is a nomination order, so nothing is priced by slot.
    #[serde(default = "snake")]
    pub draft_type: String,
    /// cv | espn: whose pricing grades the seats (the backend's rule about whose board the room is).
    #[serde(default = "cv")]
    pub grade_basis: String,
}

/// One pick, against the pool's board and the market's.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "RecapPick")]
pub struct PickOut {
    pub overall_pick: i64,
    pub player_id: Option<i64>,
    /// The team the pool valued him on.
    pub team: Option<String>,
    /// What our board says he is worth: a game of his in basketball, and in baseball his season over that of the last
    /// starter at his position. None when nothing values him.
    pub value: Option<f64>,
    pub cv_rank: Option<i64>,
    /// ESPN's rank, on the list the room is priced on (`rank` as it was sent).
    pub market_rank: Option<i64>,
    pub adp: Option<f64>,
    /// Our rank less the pick's number: below zero when he lasted past it.
    pub surplus_cv: Option<i64>,
    /// The same of his ADP.
    pub surplus_market: Option<f64>,
    /// His value less that of the player our board ranks at this pick. None in an auction.
    pub value_over_slot: Option<f64>,
    /// ESPN's auction value for him.
    pub market_value: Option<f64>,
    /// ESPN's rank less the pick's number.
    pub surplus_espn: Option<i64>,
    /// ESPN's auction value for him less that of the player ESPN ranks at this pick. None in an auction.
    pub market_value_over_slot: Option<f64>,
    /// ESPN's auction value for him less what was bid. Only in an auction.
    pub market_value_over_bid: Option<f64>,
}

/// One seat's draft, summed over its picks.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "RecapSeat")]
pub struct SeatOut {
    pub slot: i64,
    pub espn_team_id: Option<i64>,
    pub is_me: bool,
    pub picks: usize,
    /// Its picks that nothing values.
    pub unscored: usize,
    pub total_value: f64,
    pub value_over_slot: Option<f64>,
    /// A to F, on where the seat stands among this room's.
    pub grade: Option<&'static str>,
    /// Its place on what it is graded by, best first; ties share the average place.
    pub position: f64,
    /// The number of its best pick, by what it is graded by.
    pub best_pick: Option<i64>,
    pub worst_pick: Option<i64>,
    pub market_value_over_slot: Option<f64>,
    pub market_value_over_bid: Option<f64>,
    /// Its picks that ESPN has no auction value for.
    pub unpriced: usize,
}

/// One category of a seat's roster, ranked among the seats.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct CategoryLine {
    pub key: String,
    pub label: String,
    pub z_sum: f64,
    pub rank: f64,
    pub roto_points: f64,
}

/// A seat's categories against one other seat.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct H2HCell {
    pub opponent_slot: i64,
    pub won: usize,
    pub lost: usize,
    pub tied: usize,
}

/// Where one seat's roster stands among the others.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "RecapStanding")]
pub struct StandingOut {
    pub slot: i64,
    /// Empty in a points league, as `h2h` is.
    pub categories: Vec<CategoryLine>,
    pub roto_points: Option<f64>,
    pub roto_rank: Option<f64>,
    /// What its players are worth over the season. Only in a points league, as `value_rank` is.
    pub season_value: Option<f64>,
    pub value_rank: Option<f64>,
    /// The categories it wins in an average matchup; a tie counts half.
    pub expected_wins: Option<f64>,
    pub h2h: Vec<H2HCell>,
}

/// A finished draft graded: every pick, every seat, and the season the rosters project to.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RecapAnswer {
    /// In pick order.
    pub picks: Vec<PickOut>,
    /// One per seat that made a pick, by seat.
    pub seats: Vec<SeatOut>,
    pub standings: Vec<StandingOut>,
    /// The quantity a seat's grade ranks on, by name.
    pub graded_by: &'static str,
    /// The picks that nothing values.
    pub unscored: usize,
    /// The picks that name no seat.
    pub unattributed: usize,
    /// The morning of the live projection that priced the pool; None before opening night and on
    /// the blend.
    pub live_as_of: Option<NaiveDate>,
}

/// Key -> position, best (highest) first, ties sharing the average position: twelve seats always
/// spend 78 positions between them however they tie.
fn positions_of(totals: &BTreeMap<i64, f64>) -> BTreeMap<i64, f64> {
    totals
        .iter()
        .map(|(key, total)| {
            let better = totals.values().filter(|other| *other > total).count();
            let tied = totals.values().filter(|other| *other == total).count();
            (*key, better as f64 + 1.0 + (tied as f64 - 1.0) / 2.0)
        })
        .collect()
}

/// A forced quintile curve over the seats in this room.
fn grade_for(position: f64, seats: usize) -> Option<&'static str> {
    if seats == 0 {
        return None;
    }
    let index = ((position - 1.0) * GRADE_CURVE.len() as f64 / seats as f64) as i64;
    Some(GRADE_CURVE[index.clamp(0, GRADE_CURVE.len() as i64 - 1) as usize])
}

/// One rounding over the terms, never a sum of separately rounded sums.
fn total(values: impl IntoIterator<Item = f64>, decimals: usize) -> f64 {
    let rounded = round(pyfloat::sum(values), decimals);
    if rounded == 0.0 {
        0.0
    } else {
        rounded
    }
}

fn graded_by_for(espn: bool, priced_by_slot: bool) -> &'static str {
    match (espn, priced_by_slot) {
        (true, true) => "market_value_over_slot",
        (true, false) => "market_value_over_bid",
        (false, true) => "value_over_slot",
        (false, false) => "value",
    }
}

/// The recap of one room. `live` is the engine's rows when its state can price the pool
/// (`draft::live_from`), as for the board.
pub fn recap(req: &RecapRequest, live: Option<&Live>) -> Result<RecapAnswer, Refused> {
    let board = &req.board;
    check(board, live)?;
    if req.picks.len() > MAX_PICKS {
        return Err(bad("more picks than a draft makes"));
    }
    // the seats are the picks' own slots, and the standings compare every seat with every other
    let seated: BTreeSet<i64> = req.picks.iter().filter_map(|p| p.slot).collect();
    if seated.len() > MAX_TEAMS as usize {
        return Err(bad("more seats than a league has"));
    }
    if req.picks.iter().any(|p| p.bid.is_some_and(|b| !b.is_finite())) {
        return Err(bad("a bid is not a number"));
    }
    let espn = match req.grade_basis.as_str() {
        "cv" => false,
        "espn" => true,
        other => return Err(bad(format!("no grading called {other:?}"))),
    };
    let people: BTreeMap<i64, &PersonIn> = board.people.iter().map(|p| (p.player_id, p)).collect();
    let pool = build_pool(board, live, &people)?;
    let by_category = format_of(&board.league)? != Format::Points;
    let priced_by_slot = match req.draft_type.as_str() {
        "snake" => true,
        "auction" => false,
        other => return Err(bad(format!("no draft called {other:?}"))),
    };

    // our ladder, best first: the player ranked at pick k is rung k whether or not anybody drafted him
    let cv_rank: BTreeMap<i64, usize> = pool.entries.iter().enumerate().map(|(i, v)| (v.id, i + 1)).collect();
    // ESPN's: one rung per ranked player, ties on rank broken by id
    let mut espn_ladder: Vec<(i64, i64, Option<f64>)> =
        people.values().filter_map(|p| p.rank.map(|rank| (rank, p.player_id, p.auction))).collect();
    espn_ladder.sort_by_key(|(rank, id, _)| (*rank, *id));
    let rung = |overall: i64, len: usize| {
        (priced_by_slot && overall > 0 && overall as usize <= len).then(|| overall as usize - 1)
    };

    let mut order: Vec<&PickIn> = req.picks.iter().collect();
    order.sort_by_key(|p| p.overall_pick);
    let picks: Vec<PickOut> = order
        .iter()
        .map(|pick| {
            let valued = pick.player_id.and_then(|id| cv_rank.get(&id)).map(|rank| (*rank, &pool.entries[rank - 1]));
            let value = valued.map(|(_, v)| pool.worth(v));
            let market = pick.player_id.and_then(|id| people.get(&id));
            let market_rank = market.and_then(|p| p.rank);
            let adp = market.and_then(|p| p.adp);
            let market_value = market.and_then(|p| p.auction);
            let slot_value = rung(pick.overall_pick, pool.entries.len()).map(|i| pool.worth(&pool.entries[i]));
            let espn_slot_value = rung(pick.overall_pick, espn_ladder.len()).and_then(|i| espn_ladder[i].2);
            PickOut {
                overall_pick: pick.overall_pick,
                player_id: pick.player_id,
                team: valued.and_then(|(_, v)| pool.rows[&v.id].team.clone()),
                value,
                cv_rank: valued.map(|(rank, _)| rank as i64),
                market_rank,
                adp,
                surplus_cv: valued.map(|(rank, _)| rank as i64 - pick.overall_pick),
                surplus_market: adp.map(|adp| round(adp - pick.overall_pick as f64, 1)),
                value_over_slot: value.zip(slot_value).map(|(v, slot)| round(v - slot, VALUE_DECIMALS)),
                market_value,
                surplus_espn: market_rank.map(|rank| rank - pick.overall_pick),
                market_value_over_slot: market_value
                    .zip(espn_slot_value)
                    .map(|(v, slot)| round(v - slot, VALUE_DECIMALS)),
                market_value_over_bid: match (priced_by_slot, market_value, pick.bid) {
                    (false, Some(v), Some(bid)) => Some(round(v - bid, VALUE_DECIMALS)),
                    _ => None,
                },
            }
        })
        .collect();

    // ---- the seats ----
    let mut by_seat: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for (i, pick) in order.iter().enumerate() {
        if let Some(slot) = pick.slot {
            by_seat.entry(slot).or_default().push(i);
        }
    }
    let graded = |i: usize| -> Option<f64> {
        let p = &picks[i];
        match (espn, priced_by_slot) {
            (true, true) => p.market_value_over_slot,
            (true, false) => p.market_value_over_bid,
            (false, true) => p.value_over_slot,
            (false, false) => p.value,
        }
    };
    let totals: BTreeMap<i64, f64> = by_seat
        .iter()
        .map(|(slot, entries)| (*slot, total(entries.iter().filter_map(|i| graded(*i)), VALUE_DECIMALS)))
        .collect();
    let places = positions_of(&totals);
    let my_slot = board.room.my_slot;
    let seats: Vec<SeatOut> = by_seat
        .iter()
        .map(|(slot, entries)| {
            // the first of the best and the first of the worst, in pick order
            let mut best: Option<(f64, usize)> = None;
            let mut worst: Option<(f64, usize)> = None;
            for i in entries {
                if let Some(g) = graded(*i) {
                    if best.is_none_or(|(b, _)| g > b) {
                        best = Some((g, *i));
                    }
                    if worst.is_none_or(|(w, _)| g < w) {
                        worst = Some((g, *i));
                    }
                }
            }
            let of =
                |f: fn(&PickOut) -> Option<f64>| total(entries.iter().filter_map(|i| f(&picks[*i])), VALUE_DECIMALS);
            SeatOut {
                slot: *slot,
                espn_team_id: entries.iter().find_map(|i| order[*i].espn_team_id),
                is_me: match my_slot {
                    Some(mine) => *slot == mine,
                    None => entries.iter().any(|i| order[*i].by_me),
                },
                picks: entries.len(),
                unscored: entries.iter().filter(|i| picks[**i].value.is_none()).count(),
                total_value: of(|p| p.value),
                value_over_slot: priced_by_slot.then(|| of(|p| p.value_over_slot)),
                grade: grade_for(places[slot], by_seat.len()),
                position: places[slot],
                best_pick: best.map(|(_, i)| picks[i].overall_pick),
                worst_pick: worst.map(|(_, i)| picks[i].overall_pick),
                market_value_over_slot: priced_by_slot.then(|| of(|p| p.market_value_over_slot)),
                market_value_over_bid: (!priced_by_slot).then(|| of(|p| p.market_value_over_bid)),
                unpriced: entries.iter().filter(|i| picks[**i].market_value.is_none()).count(),
            }
        })
        .collect();

    // ---- where the drafted rosters would finish ----
    let slots: Vec<i64> = by_seat.keys().copied().collect();
    // each seat's players the pool values, in pick order
    let held_by = |slot: &i64| -> Vec<usize> {
        by_seat[slot].iter().filter_map(|i| order[*i].player_id).filter_map(|id| cv_rank.get(&id).copied()).collect()
    };
    let standings: Vec<StandingOut> = if !by_category {
        let totals: BTreeMap<i64, f64> = slots
            .iter()
            .map(|slot| {
                (
                    *slot,
                    total(held_by(slot).into_iter().map(|rank| pool.entries[rank - 1].season_value), VALUE_DECIMALS),
                )
            })
            .collect();
        let places = positions_of(&totals);
        slots
            .iter()
            .map(|slot| StandingOut {
                slot: *slot,
                season_value: Some(totals[slot]),
                value_rank: Some(places[slot]),
                ..StandingOut::default()
            })
            .collect()
    } else {
        let keys: Vec<&str> = board.league.categories.iter().map(|c| c.key.as_str()).collect();
        // a seat's strength in a category: the sum of what its players bring, the number the room's
        // need bars are built from all draft
        let held: BTreeMap<i64, Vec<f64>> = slots
            .iter()
            .map(|slot| {
                let rosters: Vec<&BTreeMap<String, f64>> = held_by(slot)
                    .into_iter()
                    .filter_map(|rank| pool.entries[rank - 1].for_a_team())
                    .filter(|z| !z.is_empty())
                    .collect();
                let sums = keys
                    .iter()
                    .map(|key| total(rosters.iter().map(|z| z.get(*key).copied().unwrap_or(0.0)), Z_DECIMALS))
                    .collect();
                (*slot, sums)
            })
            .collect();
        let per_category: Vec<BTreeMap<i64, f64>> =
            (0..keys.len()).map(|k| positions_of(&slots.iter().map(|slot| (*slot, held[slot][k])).collect())).collect();
        let count = slots.len() as f64;
        let lines: BTreeMap<i64, Vec<CategoryLine>> = slots
            .iter()
            .map(|slot| {
                let rows = board
                    .league
                    .categories
                    .iter()
                    .enumerate()
                    .map(|(k, cat)| CategoryLine {
                        key: cat.key.clone(),
                        label: cat.label.clone().unwrap_or_else(|| cat.key.clone()),
                        z_sum: held[slot][k],
                        rank: per_category[k][slot],
                        roto_points: round(count - per_category[k][slot] + 1.0, 1),
                    })
                    .collect();
                (*slot, rows)
            })
            .collect();
        let roto: BTreeMap<i64, f64> =
            slots.iter().map(|slot| (*slot, total(lines[slot].iter().map(|row| row.roto_points), 1))).collect();
        let roto_places = positions_of(&roto);
        let h2h = |slot: &i64| -> Vec<H2HCell> {
            slots
                .iter()
                .filter(|other| *other != slot)
                .map(|other| {
                    let won = (0..keys.len()).filter(|k| held[slot][*k] > held[other][*k]).count();
                    let lost = (0..keys.len()).filter(|k| held[slot][*k] < held[other][*k]).count();
                    H2HCell { opponent_slot: *other, won, lost, tied: keys.len() - won - lost }
                })
                .collect()
        };
        slots
            .iter()
            .map(|slot| {
                let cells = h2h(slot);
                // categories this seat wins in an average matchup: a tie counts half
                let expected_wins = (!cells.is_empty()).then(|| {
                    let wins = pyfloat::sum(cells.iter().map(|c| c.won as f64 + c.tied as f64 / 2.0));
                    round(wins / cells.len() as f64, 2)
                });
                StandingOut {
                    slot: *slot,
                    categories: lines[slot].clone(),
                    roto_points: Some(roto[slot]),
                    roto_rank: Some(roto_places[slot]),
                    expected_wins,
                    h2h: cells,
                    ..StandingOut::default()
                }
            })
            .collect()
    };

    Ok(RecapAnswer {
        unscored: picks.iter().filter(|p| p.value.is_none()).count(),
        unattributed: order.iter().filter(|p| p.slot.is_none()).count(),
        picks,
        seats,
        standings,
        graded_by: graded_by_for(espn, priced_by_slot),
        live_as_of: pool.live_meta.as_ref().map(|(as_of, _)| *as_of),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ties_share_the_average_of_their_positions() {
        let places = positions_of(&BTreeMap::from([(1, 5.0), (2, 5.0), (3, 1.0), (4, 9.0)]));
        assert_eq!(places, BTreeMap::from([(1, 2.5), (2, 2.5), (3, 4.0), (4, 1.0)]));
        // however they tie, the seats spend the same positions between them
        assert_eq!(places.values().sum::<f64>(), 10.0);
        let level = positions_of(&BTreeMap::from([(1, 0.0), (2, 0.0), (3, 0.0)]));
        assert!(level.values().all(|p| *p == 2.0));
    }

    #[test]
    fn grades_are_a_curve_over_the_seats_in_the_room() {
        // int((position - 1) * 5 / seats), as the Python's
        assert_eq!(grade_for(1.0, 10), Some("A"));
        assert_eq!(grade_for(2.5, 10), Some("A"));
        assert_eq!(grade_for(3.0, 10), Some("B"));
        assert_eq!(grade_for(10.0, 10), Some("F"));
        // four seats top out at D; seats that all tie land on one mid-field letter
        assert_eq!(grade_for(4.0, 4), Some("D"));
        assert_eq!(grade_for(2.0, 3), Some("B"));
        assert_eq!(grade_for(1.0, 0), None);
    }

    #[test]
    fn a_total_is_rounded_once_and_never_negative_zero() {
        assert_eq!(total([0.1, 0.2, 0.3], 2), 0.6);
        assert_eq!(total([-0.001], 2).to_bits(), 0.0f64.to_bits());
        assert_eq!(total(std::iter::empty(), 2), 0.0);
        // round(2.675, 2) is 2.67 in Python: the float is just under the half
        assert_eq!(total([2.675], 2), 2.67);
    }
}
