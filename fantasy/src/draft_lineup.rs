//! My drafted players in the league's lineup, as the Draft lab's roster shows them: who sits where,
//! the starting slots still open, and where I stand against the position caps.
//!
//! Players are seated best first, each at the most specific open slot he can play. With none open,
//! those before him move over whenever a chain of moves makes room, so a slot shows open only when
//! no arrangement of my players fills it. Whoever no starting slot can take sits on the bench, and
//! past the bench he has no slot at all.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;
use sport::Sport;

use crate::week::source::admits;

/// The five ESPN positions a player can be primary at.
pub(crate) const ESPN_POSITIONS: [&str; 5] = ["PG", "SG", "SF", "PF", "C"];

/// ESPN's lineup slots in the order they are shown: the most specific first, the bench last. IR is
/// filled from the roster, never from the draft.
const SLOT_ORDER: [&str; 13] = ["PG", "SG", "SF", "PF", "C", "G", "F", "SG/SF", "G/F", "PF/C", "F/C", "UT", "BE"];
const BENCH: &str = "BE";
const ANYONE: &str = "UT";

/// The providers' other names for a slot.
fn canonical(slot: &str) -> String {
    let name = slot.trim();
    match name.to_uppercase().as_str() {
        "UTIL" => ANYONE,
        "BN" | "BENCH" => BENCH,
        "IL" | "IL+" => "IR",
        _ => name,
    }
    .to_string()
}

/// One of my drafted players.
#[derive(Clone, Debug, PartialEq)]
pub struct Drafted<'a> {
    pub who: Who,
    /// Per game, as the room values him; 0 when nothing does.
    pub value: f64,
    /// The ESPN lineup slots he can start in, when known.
    pub slots: Option<&'a [String]>,
    /// His ESPN primary position: the stand-in when his slots aren't known, and what a cap counts.
    pub primary: Option<&'a str>,
}

/// A drafted player: by his id, or by my pick that took him when the database doesn't know him yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[schemars(rename = "DraftedPlayer")]
pub struct Who {
    pub player_id: Option<i64>,
    /// The pick's number, only for a player with no id.
    pub pick: Option<i64>,
}

/// One slot of the league's lineup, and who sits in it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "DraftSeat")]
pub struct Seat {
    pub slot: String,
    /// None: the slot is open.
    pub holder: Option<Who>,
}

/// The seats still empty at one starting slot.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "OpenSeats")]
pub struct Open {
    pub slot: String,
    pub count: usize,
}

/// How many of my players are at a capped position, and how many the league allows.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PositionCap")]
pub struct Cap {
    pub position: String,
    pub count: i64,
    pub limit: i64,
}

/// My drafted players in the league's lineup.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "DraftLineup")]
pub struct Lineup {
    /// Every slot of the league, the most specific first and the bench last; empty when its lineup
    /// isn't known.
    pub seats: Vec<Seat>,
    /// Players no slot is left for.
    pub overflow: Vec<Who>,
    /// The starting slots still empty.
    pub open: Vec<Open>,
    /// My players at each capped primary position.
    pub caps: Vec<Cap>,
}

/// Whether he can start in a slot: by his own slots when they are known, else by his primary
/// position, else only where anyone can.
fn starts_at(player: &Drafted, slot: &str) -> bool {
    match (player.slots.filter(|s| !s.is_empty()), player.primary) {
        (Some(slots), _) => slots.iter().any(|s| canonical(s) == slot),
        (None, Some(position)) if ESPN_POSITIONS.contains(&position) => admits(Sport::Nba, slot, position),
        (None, _) => slot == ANYONE,
    }
}

/// Seat player `i`: at the first of his seats that is open, else at one whose holder can move over.
fn place(i: usize, seats: &[Vec<usize>], owner: &mut [Option<usize>], tried: &mut [bool]) -> bool {
    if let Some(&open) = seats[i].iter().find(|j| owner[**j].is_none()) {
        owner[open] = Some(i);
        return true;
    }
    for &j in &seats[i] {
        if tried[j] {
            continue;
        }
        tried[j] = true;
        if owner[j].is_some_and(|holder| place(holder, seats, owner, tried)) {
            owner[j] = Some(i);
            return true;
        }
    }
    false
}

/// My players over the league's slots.
pub fn lineup(roster_slots: &[(String, i64)], limits: &BTreeMap<String, i64>, players: &[Drafted]) -> Lineup {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (slot, count) in roster_slots {
        *counts.entry(canonical(slot)).or_default() += (*count).clamp(0, 64) as usize;
    }
    let slots: Vec<&str> = SLOT_ORDER.iter().flat_map(|s| vec![*s; counts.get(*s).copied().unwrap_or(0)]).collect();
    let starting = slots.iter().filter(|s| **s != BENCH).count();

    let mut order: Vec<&Drafted> = players.iter().collect();
    order.sort_by(|a, b| b.value.partial_cmp(&a.value).unwrap_or(std::cmp::Ordering::Equal).then(a.who.cmp(&b.who)));
    let seats: Vec<Vec<usize>> =
        order.iter().map(|p| (0..starting).filter(|i| starts_at(p, slots[*i])).collect()).collect();
    let mut owner: Vec<Option<usize>> = vec![None; slots.len()];
    let mut left = Vec::new();
    for i in 0..order.len() {
        if !place(i, &seats, &mut owner, &mut vec![false; slots.len()]) {
            left.push(i);
        }
    }
    let mut left = left.into_iter();
    for holder in owner.iter_mut().skip(starting) {
        *holder = left.next();
    }

    let mut open: Vec<Open> = Vec::new();
    for (slot, holder) in slots.iter().zip(&owner).take(starting) {
        if holder.is_some() {
            continue;
        }
        match open.last_mut().filter(|o| o.slot == *slot) {
            Some(same) => same.count += 1,
            None => open.push(Open { slot: slot.to_string(), count: 1 }),
        }
    }
    Lineup {
        seats: slots
            .iter()
            .zip(&owner)
            .map(|(slot, holder)| Seat { slot: slot.to_string(), holder: holder.map(|i| order[i].who) })
            .collect(),
        overflow: left.map(|i| order[i].who).collect(),
        open,
        caps: caps(limits, players),
    }
}

/// My players at each capped position, in position order. ESPN counts a cap by primary position,
/// not by where a player is eligible.
fn caps(limits: &BTreeMap<String, i64>, players: &[Drafted]) -> Vec<Cap> {
    let place = |position: &str| ESPN_POSITIONS.iter().position(|p| *p == position).unwrap_or(ESPN_POSITIONS.len());
    let mut out: Vec<Cap> = limits
        .iter()
        .map(|(position, limit)| Cap {
            position: position.clone(),
            count: players.iter().filter(|p| p.primary == Some(position)).count() as i64,
            limit: *limit,
        })
        .collect();
    out.sort_by_key(|c| place(&c.position));
    out
}
