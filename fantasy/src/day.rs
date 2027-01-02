//! The day's lineup ("Facts in Python, processing in Rust", step 4a): who starts, who goes to IR and
//! the late-scratch reaction, planned over one board and ordered by the engine's prices for the day.
//!
//! A port of the backend's fill-only planner (`services/lineup_planner.py`), with its rules:
//!
//! - Tiers decide who may displace whom. A: a game and not out or doubtful (an upgraded doubtful,
//!   one who was out before, is A). A2: a game and doubtful. B: a game but out. C: no game. A bench
//!   player takes an active slot only when it is empty or its holder is in a strictly worse tier,
//!   directly or through a chain of shifts (the shortest chain wins; an empty slot beats an
//!   eviction; the worst holder, then the lowest priced, sits). Locked players never move, and IR and
//!   the unused slots are never touched by the fill. The fill's chains come back netted, one move per
//!   player, so the whole fill is one transaction ESPN takes (the Python sent a player twice when a
//!   later chain shifted him, and ESPN's writer refused the lineup).
//! - IR housekeeping (`plan_ir`) judges every action against the board as it stands: healthy players
//!   leave IR while the roster has a spot, the most valuable first; injured players who sit today take
//!   IR's open seats, starters first, then the least valuable. One expected to play stays off IR.
//! - `ir_first`: the fill plans on a board where a bench player headed to IR is there already, so IR
//!   wins over a start.
//! - The reaction (`plan_reaction`) answers one player's verdict change and nothing else: a starter
//!   now out or doubtful sits only when the whole fill would bench him, and only for the first bench
//!   player who can take his slot; a bench player now available starts when the fill would start him.
//!
//! What changed from the Python: the order. Python broke ties on each player's stored average. Here
//! a player the engine prices is worth what it expects him to score on the board's day (his night's
//! line under the league's weights, times the chance he plays it) when his team plays that day, and
//! what it expects per game of his team ahead when it doesn't; IR's choices read the second, since a
//! roster spot is about the weeks ahead, not tonight. A category league's night is worth the category
//! value of the engine's line (`scoring::category_scoring`, step 7b), the scale of the backend's
//! stored category value; a points league that scores double-doubles prices the line's chance of
//! one. A player the engine doesn't price (no NBA id, none it carries, or no engine state) keeps the
//! value the backend sends, the stored average, so with no engine every answer is the Python's own.
//!
//! What a sport may add to that, and basketball doesn't:
//!
//! - A player the engine prices has a game only where it gives him one: his team may play without him, as
//!   it does on four of a starting pitcher's five days.
//! - One it expects to cost points today doesn't start, and sits if he is starting: an empty slot is worth
//!   more. Only the engine's own price says so, never a stored average.
//! - Where a sport has two kinds of player, he counts in the slots of the kind he is worth the most in
//!   today, so a catcher who once pitched is never put in a pitcher's slot. One who is worth something in
//!   both (he hits and pitches) moves to his better kind's slots when there is room, and takes the other
//!   kind's when there isn't.
//! - Where a kind of player takes turns, one who starts today takes the slot of one who doesn't and is expected
//!   to add less, a reliever's or a starter's between two turns. They are never short of a game to be left in
//!   for, so nobody would have to be out for a start to be made.
//! - In a league that limits a matchup's starts (`limit`), one of today's that isn't among the best use of
//!   those left (`limits::best_use`) isn't made: the pitcher sits, and the start is there for a better one.
//!   One who hits too can still do that.
//!
//! The backend keeps what is per user or a fact: it reads the board from ESPN, puts our verdicts on
//! it, and turns Dime's holds into the two lists the fill reads (`pinned`: locked for the day;
//! `sitting`: a player Dime expects to miss, out for the fill). The ESPN slot ids and the status
//! words come in the request (`rules`), as cv-core spells them, so nothing here copies them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::{ByKind, PositionWeights, Sport};

use crate::limits::{best_use, start_on, starts_of, with_room, LimitAhead, Start};
use crate::price::{Prices, Source};
use crate::scoring::{check_categories, scoring_for};
use crate::valuation::Category;
use crate::week::worth::{his_own, Holds};
use crate::Refused;

pub const BAD: &str = "DAY_BAD_REQUEST";
/// The most players one board may carry (a roster's every slot, bench and IR included).
pub const MAX_PLAYERS: usize = 64;
/// The most slots a board may name, as a league's roster may have.
pub const MAX_SLOTS: i64 = 64;
/// A chain's longest reach: the filler, up to three shifts and the player who sits.
pub const MAX_CHAIN_HOPS: usize = 4;

const TIER_A: u8 = 0;
/// He takes turns (`Sport::plays_daily`) and isn't expected to start today: in between A and A2.
const TIER_WAITS: u8 = 1;
const TIER_A2: u8 = 2;
const TIER_B: u8 = 3;
const TIER_C: u8 = 4;
/// He starts today: more likely than not.
const STARTS: f64 = 0.5;

// ------------------------------------------------------------------ request

/// The board's vocabulary, as cv-core spells it (`cv_core.espn_vocab`): the slot ids that score, the
/// bench's and IR's, the slots nothing edits, and which status words are out, may go to IR, and are
/// doubtful.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[schemars(rename = "BoardRules")]
pub struct Rules {
    pub active: Vec<i64>,
    pub bench: i64,
    pub ir: i64,
    #[serde(default)]
    pub untouchable: Vec<i64>,
    pub out: Vec<String>,
    pub ir_statuses: Vec<String>,
    pub doubtful: Vec<String>,
}

/// Our verdict as the planner's status word, and the one before it (out before doubtful is an
/// upgrade).
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct StatusIn {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub previous: Option<String>,
}

/// One player on the board, as ESPN has him.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct DayPlayer {
    /// ESPN id: how the board and its moves name him.
    pub player_id: i64,
    /// NBA id: how the engine knows him.
    #[serde(default)]
    pub nba_id: Option<i64>,
    pub name: String,
    pub slot_id: i64,
    #[serde(default)]
    pub eligible_slot_ids: Vec<i64>,
    pub has_game: bool,
    #[serde(default)]
    pub locked: bool,
    /// ESPN's `injured` flag: its IR rule.
    #[serde(default)]
    pub injured: bool,
    /// "vs LAL · 7:30 PM", the note on a start.
    #[serde(default)]
    pub game_note: Option<String>,
    /// ESPN's status word.
    #[serde(default)]
    pub status: Option<String>,
    /// Our verdict, where the backend put one on him.
    #[serde(default)]
    pub verdict: Option<StatusIn>,
    /// The backend's value for him (the stored average, or the category value): his worth wherever
    /// the engine doesn't price him.
    #[serde(default)]
    pub value: f64,
}

/// Which status a board reads: ESPN's alone, or our verdicts where we have one.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Statuses {
    Espn,
    Verdicts,
}

/// Ask for the day's best lineup.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct FillAsk {
    pub statuses: Statuses,
    /// Plan on `ir_first`'s board (needs the `ir` ask).
    #[serde(default)]
    pub ir_first: bool,
}

/// Ask for the moves to and from IR.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct IrAsk {
    /// Whose statuses say who plays today (one expected to play stays off IR). IR's own moves read
    /// ESPN's statuses, since ESPN enforces them.
    pub playing: Statuses,
}

/// Ask how to cover one player who turned out not to play.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct ReactionAsk {
    pub trigger_player_id: i64,
    pub statuses: Statuses,
}

/// One board and the plans asked of it.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct DayRequest {
    /// The board's fantasy day.
    pub day: NaiveDate,
    /// The sport the league plays; basketball when it isn't said.
    #[serde(default)]
    pub sport: Sport,
    /// A points league's weights, by the sport's stat keys; none for a category league.
    #[serde(default)]
    pub weights: Option<BTreeMap<String, f64>>,
    /// Points per stat for one position only, in place of `weights`' own; empty in most leagues.
    #[serde(default)]
    pub position_weights: PositionWeights,
    /// A category league's categories. With neither, every player keeps the backend's value.
    #[serde(default)]
    pub categories: Option<Vec<Category>>,
    pub rules: Rules,
    /// Slot id -> how many the league has.
    pub slot_counts: BTreeMap<i64, i64>,
    pub players: Vec<DayPlayer>,
    /// Dime's pins for the day: locked for the fill.
    #[serde(default)]
    pub pinned: Vec<i64>,
    /// Players Dime expects to miss the day: out for the fill.
    #[serde(default)]
    pub sitting: Vec<i64>,
    /// Your limit on a stat in the day's matchup, in a league that has one: a pitching staff's starts.
    #[serde(default)]
    pub limit: Option<LimitAhead>,
    #[serde(default)]
    pub fill: Option<FillAsk>,
    #[serde(default)]
    pub ir: Option<IrAsk>,
    #[serde(default)]
    pub reaction: Option<ReactionAsk>,
}

// ------------------------------------------------------------------ answer

/// One player moved between two slots.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "DayMove")]
pub struct Move {
    pub player_id: i64,
    pub from_slot_id: i64,
    pub to_slot_id: i64,
    /// start | bench | shift
    pub role: String,
    pub note: Option<String>,
}

/// A player with a game the plan could not start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Unfilled {
    pub player_id: i64,
    pub name: String,
    pub slot_id: i64,
    /// no_eligible_slot | slot_holder_locked
    pub reason: String,
}

/// Lineup moves for the day, and the players it found no spot for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "DayPlan")]
pub struct Plan {
    pub moves: Vec<Move>,
    pub unfilled: Vec<Unfilled>,
    pub summary: String,
}

/// A player who should go to IR, or come back from it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct IrAction {
    /// ir_in (an active or bench slot -> IR) | ir_out (IR -> an open active slot or the bench)
    pub kind: String,
    pub player_id: i64,
    /// None when the roster has no spot for the player coming back.
    #[serde(rename = "move")]
    pub mv: Option<Move>,
    /// roster_full
    pub blocked_reason: Option<String>,
}

/// What a player is worth to the plans: on the board's day, and per game of his team ahead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "DayValue")]
pub struct Value {
    pub player_id: i64,
    pub day: f64,
    pub ahead: f64,
    /// Priced by the engine (false: the backend's value).
    pub projected: bool,
}

/// What was asked of the board, and each player's worth to it. A plan that wasn't asked for is
/// null.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DayAnswer {
    pub values: Vec<Value>,
    pub fill: Option<Plan>,
    pub ir: Option<Vec<IrAction>>,
    pub reaction: Option<Plan>,
}

// ------------------------------------------------------------------ the board

struct Vocab {
    active: BTreeSet<i64>,
    bench: i64,
    ir: i64,
    out: BTreeSet<String>,
    ir_statuses: BTreeSet<String>,
    doubtful: BTreeSet<String>,
}

impl Vocab {
    fn of(r: &Rules) -> Vocab {
        let up = |v: &[String]| v.iter().map(|s| s.to_uppercase()).collect();
        Vocab {
            active: r.active.iter().copied().collect(),
            bench: r.bench,
            ir: r.ir,
            out: up(&r.out),
            ir_statuses: up(&r.ir_statuses),
            doubtful: up(&r.doubtful),
        }
    }

    fn is_active(&self, slot: i64) -> bool {
        self.active.contains(&slot)
    }
}

/// A pitcher's start of the board's day.
#[derive(Clone, Copy, Debug)]
struct Today {
    start: Start,
    /// What it adds when he can hit instead: less than `start` for one who hits too, and below 0 for one who is
    /// worth more hitting.
    gain: f64,
    /// He is there to start, and not one who relieves and starts now and then.
    mostly: bool,
    /// It is in the other kind of player's slots than those he counts in: he hits today, and pitches too.
    other: bool,
}

/// A player as the planner sees him (the Python's `PlannerPlayer`).
#[derive(Clone, Debug)]
struct P {
    id: i64,
    name: String,
    slot: i64,
    eligible: BTreeSet<i64>,
    has_game: bool,
    status: Option<String>,
    previous: Option<String>,
    locked: bool,
    injured: bool,
    note: Option<String>,
    /// Worth on the board's day: the fill's and the reaction's order.
    value: f64,
    /// Worth per game ahead: IR's order.
    ahead: f64,
    /// The engine gives him no game today in the slots he counts in, though his team has one.
    idle: bool,
    /// He counts as the kind of player who takes turns, and his is today.
    takes_turns: bool,
    starts: bool,
    /// Why he stays out of the lineup today, though he plays: the engine expects him to cost points, or his
    /// start is better kept.
    sits: Option<&'static str>,
    /// His start of today, where the league limits them.
    start: Option<Today>,
    /// What he is worth today in the other kind of player's slots, and those slots. `eligible` and `value`
    /// are the kind's he is in, or his better one's on the bench.
    other: Option<(BTreeSet<i64>, f64)>,
}

fn upper(s: Option<&str>, default: &str) -> String {
    s.unwrap_or(default).to_uppercase()
}

impl P {
    fn is_out(&self, v: &Vocab) -> bool {
        v.out.contains(&upper(self.status.as_deref(), "ACTIVE"))
    }

    fn is_doubtful(&self, v: &Vocab) -> bool {
        v.doubtful.contains(&upper(self.status.as_deref(), "ACTIVE"))
    }

    /// Doubtful after being out: trending toward playing, so treated as healthy.
    fn upgraded_doubtful(&self, v: &Vocab) -> bool {
        self.is_doubtful(v) && v.out.contains(&upper(self.previous.as_deref(), ""))
    }

    /// ESPN lists IR in every player's slots and enforces "must be injured" when the move lands, so
    /// IR eligibility is the injury flag or an IR status (a suspension is out but never IR).
    fn ir_eligible(&self, v: &Vocab) -> bool {
        self.eligible.contains(&v.ir)
            && (self.injured || v.ir_statuses.contains(&upper(self.status.as_deref(), "ACTIVE")))
    }

    /// Whom he may displace, and who may displace him.
    fn tier(&self, v: &Vocab) -> u8 {
        match self.health(v) {
            _ if self.sits.is_some() => TIER_C,
            TIER_A if self.takes_turns && !self.starts => TIER_WAITS,
            tier => tier,
        }
    }

    /// Whether he may take the slot of one who would sit for him.
    fn displaces(&self, holder: &P, v: &Vocab) -> bool {
        let tier = holder.tier(v);
        tier > self.tier(v) && (tier != TIER_WAITS || self.value > holder.value)
    }

    /// Whether he plays today in the slots he counts in, whatever he is worth.
    fn health(&self, v: &Vocab) -> u8 {
        if !self.has_game {
            TIER_C
        } else if self.is_out(v) {
            TIER_B
        } else if self.is_doubtful(v) && !self.upgraded_doubtful(v) {
            TIER_A2
        } else {
            TIER_A
        }
    }

    fn bench_note(&self) -> String {
        if self.idle && self.other.is_some() {
            "nothing to do in that slot today".to_string()
        } else if self.idle {
            "not playing today".to_string()
        } else if !self.has_game {
            "no game today".to_string()
        } else {
            self.sits.map_or_else(|| upper(self.status.as_deref(), "OUT"), String::from)
        }
    }

    /// The same player on the bench, counted as the other kind he is worth something as.
    fn turned(&self, v: &Vocab) -> Option<P> {
        let (eligible, value) = self.other.clone().filter(|(_, value)| *value > 0.0)?;
        let other = self.sits.is_none().then(|| (self.eligible.clone(), self.value));
        let (slot, takes_turns) = (v.bench, !self.takes_turns);
        Some(P { slot, eligible, value, takes_turns, other, has_game: true, idle: false, sits: None, ..self.clone() })
    }
}

/// The planner's slots: how many of each active slot the league has, and the whole slot table.
struct Board<'a> {
    v: &'a Vocab,
    counts: &'a BTreeMap<i64, i64>,
    capacity: BTreeMap<i64, i64>,
}

impl<'a> Board<'a> {
    fn new(v: &'a Vocab, counts: &'a BTreeMap<i64, i64>) -> Board<'a> {
        let capacity = v.active.iter().map(|&s| (s, counts.get(&s).copied().unwrap_or(0))).collect();
        Board { v, counts, capacity }
    }

    fn cap(&self, slot: i64) -> i64 {
        self.capacity.get(&slot).copied().unwrap_or(0)
    }

    /// ESPN's roster limit: how many players may be off IR (every slot but IR).
    fn roster_spots(&self) -> i64 {
        self.counts.iter().filter(|(&k, _)| k != self.v.ir).map(|(_, &n)| n).sum()
    }
}

fn occupants(players: &[P]) -> BTreeMap<i64, Vec<usize>> {
    let mut by_slot: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for (i, p) in players.iter().enumerate() {
        by_slot.entry(p.slot).or_default().push(i);
    }
    by_slot
}

fn index_of(players: &[P], id: i64) -> Option<usize> {
    players.iter().position(|p| p.id == id)
}

/// filler -> slots[0]; shifters[i] slots[i] -> slots[i+1]; evicted (if any) slots[-1] -> bench.
#[derive(Clone, Debug)]
struct Path {
    slots: Vec<i64>,
    shifters: Vec<usize>,
    evicted: Option<usize>,
}

/// How a path ends, compared as the Python's tuples: an empty slot `(0, 0, 0.0, slot)` before an
/// eviction `(1, -tier, value, slot)`.
type Key = (u8, i16, f64, i64);

fn less(a: &Key, b: &Key) -> bool {
    match a.0.cmp(&b.0).then(a.1.cmp(&b.1)) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => match a.2.partial_cmp(&b.2) {
            Some(std::cmp::Ordering::Less) => true,
            Some(std::cmp::Ordering::Greater) => false,
            _ => a.3 < b.3,
        },
    }
}

/// The shortest alternating path from the bench into an eligible slot (the Python's `_find_path`):
/// a breadth-first search over (slot, mover). A slot with spare room ends a path; a full one ends it
/// when an unlocked holder is in a strictly worse tier than the filler (he sits); otherwise an
/// unlocked holder may shift to another of his active slots and the search goes on. `evictable`
/// limits who may sit, and `allow_empty: false` refuses a path that ends in a spare slot.
fn find_path(filler: &P, board: &[P], b: &Board, evictable: Option<&BTreeSet<i64>>, allow_empty: bool) -> Option<Path> {
    let v = b.v;
    let occ = occupants(board);
    let start: Vec<i64> = filler.eligible.iter().copied().filter(|&s| v.is_active(s) && b.cap(s) > 0).collect();
    if start.is_empty() {
        return None;
    }
    let mut queue: VecDeque<(Vec<i64>, Vec<usize>)> = start.iter().map(|&s| (vec![s], Vec::new())).collect();
    let mut visited: BTreeSet<i64> = BTreeSet::from([filler.id]);
    let mut best: Option<(Key, Path)> = None;
    let mut best_depth: Option<usize> = None;
    let empty: Vec<usize> = Vec::new();

    while let Some((slots, shifters)) = queue.pop_front() {
        let depth = slots.len();
        if best_depth.is_some_and(|d| depth > d) {
            break;
        }
        let slot = *slots.last().expect("a path has a slot");
        let holders = occ.get(&slot).unwrap_or(&empty);
        if (holders.len() as i64) < b.cap(slot) {
            if allow_empty {
                let key: Key = (0, 0, 0.0, slot);
                if best.as_ref().is_none_or(|(k, _)| less(&key, k)) {
                    best = Some((key, Path { slots: slots.clone(), shifters: shifters.clone(), evicted: None }));
                    best_depth = Some(depth);
                }
            }
            continue;
        }
        let shifting: BTreeSet<i64> = shifters.iter().map(|&i| board[i].id).collect();
        for &h in holders {
            let holder = &board[h];
            if holder.locked || shifting.contains(&holder.id) {
                continue;
            }
            let tier = holder.tier(v);
            if filler.displaces(holder, v) && evictable.is_none_or(|e| e.contains(&holder.id)) {
                let key: Key = (1, -(tier as i16), holder.value, slot);
                if best.as_ref().is_none_or(|(k, _)| less(&key, k)) {
                    best = Some((key, Path { slots: slots.clone(), shifters: shifters.clone(), evicted: Some(h) }));
                    best_depth = Some(depth);
                }
            }
        }
        if best_depth.is_some_and(|d| depth >= d) {
            continue;
        }
        if depth >= MAX_CHAIN_HOPS {
            continue;
        }
        for &h in holders {
            let holder = &board[h];
            if holder.locked || visited.contains(&holder.id) {
                continue;
            }
            for &next in &holder.eligible {
                if next == slot || !v.is_active(next) || b.cap(next) <= 0 || slots.contains(&next) {
                    continue;
                }
                visited.insert(holder.id);
                let mut s = slots.clone();
                s.push(next);
                let mut sh = shifters.clone();
                sh.push(h);
                queue.push_back((s, sh));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// The path of a bench player into the slots of the kind he is worth the most in, or into the other
/// kind's when those are taken; with him as the kind he starts as.
fn reach(
    filler: &P,
    board: &[P],
    b: &Board,
    evictable: Option<&BTreeSet<i64>>,
    allow_empty: bool,
) -> Option<(P, Path)> {
    let as_is = Some(filler.clone());
    [as_is, filler.turned(b.v)].into_iter().flatten().find_map(|p| {
        let path = find_path(&p, board, b, evictable, allow_empty)?;
        Some((p, path))
    })
}

fn apply_path(filler: &P, path: &Path, board: &[P], v: &Vocab) -> Vec<Move> {
    let mut moves = vec![Move {
        player_id: filler.id,
        from_slot_id: v.bench,
        to_slot_id: path.slots[0],
        role: "start".into(),
        note: filler.note.clone(),
    }];
    for (i, &s) in path.shifters.iter().enumerate() {
        moves.push(Move {
            player_id: board[s].id,
            from_slot_id: path.slots[i],
            to_slot_id: path.slots[i + 1],
            role: "shift".into(),
            note: None,
        });
    }
    if let Some(e) = path.evicted {
        moves.push(Move {
            player_id: board[e].id,
            from_slot_id: *path.slots.last().expect("a path has a slot"),
            to_slot_id: v.bench,
            role: "bench".into(),
            note: Some(board[e].bench_note()),
        });
    }
    moves
}

/// The board after `moves`, applied at once (swaps are pairs).
fn apply_moves(board: &[P], moves: &[Move]) -> Vec<P> {
    let target: BTreeMap<i64, i64> = moves.iter().map(|m| (m.player_id, m.to_slot_id)).collect();
    board
        .iter()
        .map(|p| match target.get(&p.id) {
            Some(&to) => P { slot: to, ..p.clone() },
            None => p.clone(),
        })
        .collect()
}

/// Why a bench player with a game stayed there; None when every slot he could reach is held by
/// someone at least as good.
fn unfilled_reason(filler: &P, board: &[P], b: &Board) -> Option<&'static str> {
    let v = b.v;
    let occ = occupants(board);
    let mut locked_worse = false;
    for &s in &filler.eligible {
        if !v.is_active(s) || b.cap(s) <= 0 {
            continue;
        }
        if occ.get(&s).is_some_and(|hs| hs.iter().any(|&h| board[h].locked && filler.displaces(&board[h], v))) {
            locked_worse = true;
        }
    }
    if locked_worse {
        return Some("slot_holder_locked");
    }
    if board.iter().any(|p| v.is_active(p.slot) && filler.displaces(p, v)) {
        return Some("no_eligible_slot");
    }
    None
}

/// Bench players who may start, best first (tier, then the highest worth, then the name).
fn fillers(board: &[P], v: &Vocab) -> Vec<i64> {
    let mut out: Vec<&P> = board.iter().filter(|p| p.slot == v.bench && !p.locked && p.tier(v) <= TIER_B).collect();
    out.sort_by(|a, b| {
        a.tier(v)
            .cmp(&b.tier(v))
            .then_with(|| b.value.partial_cmp(&a.value).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.name.cmp(&b.name))
    });
    out.into_iter().map(|p| p.id).collect()
}

fn summary(moves: &[Move], unfilled: &[Unfilled], names: &[P]) -> String {
    if moves.is_empty() {
        return "Nothing to fill: every bench player with a game is blocked or the lineup is already set.".to_string();
    }
    let name = |id: i64| names.iter().find(|p| p.id == id).map_or_else(|| id.to_string(), |p| p.name.clone());
    let mut parts: Vec<String> =
        moves.iter().filter(|m| m.role == "start").map(|m| format!("start {}", name(m.player_id))).collect();
    parts.extend(
        moves
            .iter()
            .filter(|m| m.role == "bench")
            .map(|m| format!("bench {} ({})", name(m.player_id), m.note.as_deref().unwrap_or("None"))),
    );
    let mut text = format!("{} move(s): {}", moves.len(), parts.join(", "));
    if !unfilled.is_empty() {
        text.push_str(&format!("; {} still on the bench", unfilled.len()));
    }
    text
}

/// The starters who are worth more in the other kind of player's slots go there, where one can be had.
fn turn(board: &mut Vec<P>, moves: &mut Vec<Move>, b: &Board) {
    let v = b.v;
    for i in 0..board.len() {
        let p = &board[i];
        if p.locked || !v.is_active(p.slot) {
            continue;
        }
        let better = |t: &P| p.sits.is_some() || t.value > p.value;
        let Some(turned) = p.turned(v).filter(|t| better(t) && t.health(v) <= TIER_A2) else { continue };
        let off = Move { player_id: p.id, from_slot_id: p.slot, to_slot_id: v.bench, role: "bench".into(), note: None };
        let mut without = board.clone();
        without[i] = turned.clone();
        if let Some(path) = find_path(&turned, &without, b, None, true) {
            let path_moves = apply_path(&turned, &path, &without, v);
            *board = apply_moves(&without, &path_moves);
            moves.push(off);
            moves.extend(path_moves);
        }
    }
}

/// The starters who are better left out today go to the bench, which takes anyone.
fn sit_out(board: &mut [P], moves: &mut Vec<Move>, v: &Vocab) {
    for p in board.iter_mut().filter(|p| p.sits.is_some() && !p.locked && v.is_active(p.slot)) {
        moves.push(Move {
            player_id: p.id,
            from_slot_id: p.slot,
            to_slot_id: v.bench,
            role: "bench".into(),
            note: Some(p.bench_note()),
        });
        p.slot = v.bench;
    }
}

fn plan_fill(players: &[P], b: &Board) -> Plan {
    let v = b.v;
    let mut board: Vec<P> = players.to_vec();
    let mut moves: Vec<Move> = Vec::new();
    let mut unfilled: Vec<Unfilled> = Vec::new();
    turn(&mut board, &mut moves, b);
    sit_out(&mut board, &mut moves, v);
    for id in fillers(&board, v) {
        let at = index_of(&board, id).expect("a filler is on the board");
        let current = board[at].clone();
        if current.slot != v.bench {
            continue;
        }
        match reach(&current, &board, b, None, true) {
            None => {
                let reason = if current.tier(v) == TIER_A { unfilled_reason(&current, &board, b) } else { None };
                if let Some(reason) = reason {
                    unfilled.push(Unfilled {
                        player_id: current.id,
                        name: current.name.clone(),
                        slot_id: current.slot,
                        reason: reason.to_string(),
                    });
                }
            }
            Some((starts, path)) => {
                let path_moves = apply_path(&starts, &path, &board, v);
                board[at] = starts;
                board = apply_moves(&board, &path_moves);
                moves.extend(path_moves);
            }
        }
    }
    let moves = net(moves, v.bench);
    let summary = summary(&moves, &unfilled, players);
    Plan { moves, unfilled, summary }
}

/// The fill's chains as the one transaction they add up to: each player once, from the slot he
/// stood in to the one he ends in, in the order he first moved. Chains are planned one after
/// another, so a later chain can shift a player an earlier one started (RJ Barrett off the bench
/// to UT, then UT to F to open UT for the next bench player). ESPN's writer takes a player in one
/// item only and refused such a lineup whole, so nothing at all was set. A player who ends where
/// he stood drops out. The role follows the net move and the note the last move that carried one
/// (a start keeps its game, a benched player his reason).
fn net(moves: Vec<Move>, bench: i64) -> Vec<Move> {
    let mut out: Vec<Move> = Vec::with_capacity(moves.len());
    for m in moves {
        match out.iter_mut().find(|n| n.player_id == m.player_id) {
            Some(n) => {
                n.to_slot_id = m.to_slot_id;
                if m.note.is_some() {
                    n.note = m.note;
                }
            }
            None => out.push(m),
        }
    }
    out.retain(|m| m.from_slot_id != m.to_slot_id);
    for m in &mut out {
        m.role = if m.from_slot_id == bench {
            "start"
        } else if m.to_slot_id == bench {
            "bench"
        } else {
            "shift"
        }
        .into();
    }
    out
}

fn plan_reaction(players: &[P], b: &Board, trigger_id: i64) -> Plan {
    let v = b.v;
    let none = || Plan { moves: Vec::new(), unfilled: Vec::new(), summary: summary(&[], &[], &[]) };
    let Some(trigger) = players.iter().find(|p| p.id == trigger_id) else {
        return none();
    };
    if trigger.locked {
        return none();
    }
    let full = plan_fill(players, b).moves;
    let mut moves: Vec<Move> = Vec::new();
    if v.is_active(trigger.slot) {
        if full.iter().any(|m| m.player_id == trigger_id && m.to_slot_id == v.bench) {
            let only = BTreeSet::from([trigger_id]);
            let trigger_tier = trigger.tier(v);
            for id in fillers(players, v) {
                let filler = &players[index_of(players, id).expect("on the board")];
                if filler.tier(v) >= trigger_tier {
                    break;
                }
                if let Some((filler, path)) = reach(filler, players, b, Some(&only), false) {
                    if path.evicted.is_some() {
                        moves = apply_path(&filler, &path, players, v);
                        break;
                    }
                }
            }
        }
    } else if trigger.slot == v.bench && full.iter().any(|m| m.player_id == trigger_id && m.from_slot_id == v.bench) {
        let starts = |board: &[P]| {
            let (trigger, path) = reach(trigger, board, b, None, true)?;
            Some(apply_path(&trigger, &path, board, v))
        };
        moves = starts(players).unwrap_or_else(|| {
            // room is made by a starter who is worth more in the other kind of player's slots
            let (mut board, mut turns) = (players.to_vec(), Vec::new());
            turn(&mut board, &mut turns, b);
            let path = if turns.is_empty() { None } else { starts(&board) };
            path.map_or_else(Vec::new, |path| net([turns, path].concat(), v.bench))
        });
    }
    let summary = summary(&moves, &[], players);
    Plan { moves, unfilled: Vec::new(), summary }
}

/// Where everybody goes for `him`, on the bench of a day still ahead, to start: each player moved and his new
/// slot, or nobody when the day's fill leaves him there. It is the reaction the backend asks for once a pickup
/// scheduled ahead is made (`ScheduledPickupService._start_for_idle`), when no injury tag counts yet, on the
/// values the players come with, or on what the day holds for them where their sport's model says it.
pub(crate) fn off_the_bench(
    sport: Sport,
    slots: &[(i64, i64)],
    players: &[(DayPlayer, Option<Holds>)],
    him: i64,
) -> Vec<(i64, i64)> {
    let (table, none) = (sport.slots(), BTreeSet::new);
    let v = Vocab {
        active: slots.iter().map(|(slot, _)| *slot).collect(),
        bench: table.bench(),
        ir: table.ir(),
        out: none(),
        ir_statuses: none(),
        doubtful: none(),
    };
    let counts = slots.iter().copied().collect();
    let worth = |holds: Holds| Worth {
        today: Some(holds.nights()),
        ahead: 0.0,
        start: None,
        starts: holds.start(None).is_some_and(|start| start.chance >= STARTS),
    };
    let board: Vec<P> = players.iter().map(|(p, holds)| on_board(p, sport, holds.map(worth).as_ref(), &v)).collect();
    let moves = plan_reaction(&board, &Board::new(&v, &counts), him).moves;
    moves.into_iter().map(|m| (m.player_id, m.to_slot_id)).collect()
}

/// Who the fill counts on today: a game and tier A, in the slots he counts in or the other kind's.
fn plays_today(players: &[P], v: &Vocab) -> BTreeSet<i64> {
    let plays = |p: &P| p.health(v) == TIER_A;
    players.iter().filter(|p| plays(p) || p.turned(v).is_some_and(|t| plays(&t))).map(|p| p.id).collect()
}

fn plan_ir(players: &[P], b: &Board, playing: &BTreeSet<i64>) -> Vec<IrAction> {
    let v = b.v;
    let mut occ: BTreeMap<i64, Vec<usize>> = occupants(players);
    let off_ir = players.iter().filter(|p| p.slot != v.ir).count() as i64;
    let mut room = b.roster_spots() - off_ir;
    let on_ir = occ.get(&v.ir).map_or(0, Vec::len) as i64;
    let ir_open = b.counts.get(&v.ir).copied().unwrap_or(0) - on_ir;
    let mut out: Vec<IrAction> = Vec::new();

    let mut returning: Vec<usize> = occ
        .get(&v.ir)
        .map(|ids| ids.iter().copied().filter(|&i| !players[i].locked && !players[i].ir_eligible(v)).collect())
        .unwrap_or_default();
    returning.sort_by(|&a, &c| {
        let (a, c) = (&players[a], &players[c]);
        c.ahead.partial_cmp(&a.ahead).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.name.cmp(&c.name))
    });
    for i in returning {
        let p = &players[i];
        if room <= 0 {
            out.push(IrAction {
                kind: "ir_out".into(),
                player_id: p.id,
                mv: None,
                blocked_reason: Some("roster_full".into()),
            });
            continue;
        }
        room -= 1;
        let has_room = |&s: &i64| v.is_active(s) && (occ.get(&s).map_or(0, Vec::len) as i64) < b.cap(s);
        let open = |p: &P| p.eligible.iter().copied().find(has_room).filter(|_| p.sits.is_none());
        let to = open(p).or_else(|| p.turned(v).and_then(|p| open(&p))).unwrap_or(v.bench);
        out.push(IrAction {
            kind: "ir_out".into(),
            player_id: p.id,
            mv: Some(Move {
                player_id: p.id,
                from_slot_id: v.ir,
                to_slot_id: to,
                role: "shift".into(),
                note: Some("healthy".into()),
            }),
            blocked_reason: None,
        });
        occ.entry(to).or_default().push(i);
    }

    let mut injured: Vec<&P> = players
        .iter()
        .filter(|p| {
            (v.is_active(p.slot) || p.slot == v.bench) && !p.locked && p.ir_eligible(v) && !playing.contains(&p.id)
        })
        .collect();
    injured.sort_by(|a, c| {
        let rank = |p: &P| if v.is_active(p.slot) { 0 } else { 1 };
        rank(a)
            .cmp(&rank(c))
            .then_with(|| a.ahead.partial_cmp(&c.ahead).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.name.cmp(&c.name))
    });
    for p in injured.into_iter().take(ir_open.max(0) as usize) {
        out.push(IrAction {
            kind: "ir_in".into(),
            player_id: p.id,
            mv: Some(Move {
                player_id: p.id,
                from_slot_id: p.slot,
                to_slot_id: v.ir,
                role: "shift".into(),
                note: Some(upper(p.status.as_deref(), "OUT")),
            }),
            blocked_reason: None,
        });
    }
    out
}

/// The board the fill plans on beside IR's actions: a bench player headed to IR is there already.
fn ir_first(players: &[P], ir: &[IrAction], v: &Vocab) -> Vec<P> {
    let bound: BTreeSet<i64> = ir.iter().filter(|a| a.kind == "ir_in" && a.mv.is_some()).map(|a| a.player_id).collect();
    players
        .iter()
        .map(|p| if bound.contains(&p.id) && p.slot == v.bench { P { slot: v.ir, ..p.clone() } } else { p.clone() })
        .collect()
}

/// The board as the fill should see it with Dime's holds: a pinned player is locked, and one Dime
/// expects to miss who has a game and isn't out already is out.
fn steer(players: &[P], pinned: &BTreeSet<i64>, sitting: &BTreeSet<i64>, v: &Vocab) -> Vec<P> {
    players
        .iter()
        .map(|p| {
            if pinned.contains(&p.id) {
                P { locked: true, ..p.clone() }
            } else if p.has_game && !p.is_out(v) && sitting.contains(&p.id) {
                P { status: Some("OUT".into()), ..p.clone() }
            } else {
                p.clone()
            }
        })
        .collect()
}

// ------------------------------------------------------------------ prices

/// What the engine says of a player: what he is worth today and per game of his team ahead.
#[derive(Clone, Copy)]
struct Worth {
    /// His day by kind of slot; None when his team has no game the engine knows of.
    today: Option<ByKind>,
    ahead: f64,
    /// Where the league limits starts: the kind of slot he starts in today, and the start.
    start: Option<(usize, Today)>,
    /// He takes turns, and his is today.
    starts: bool,
}

impl Worth {
    /// In the kind of slot he is worth the most in; per game ahead on a day with no game of his.
    fn day(&self) -> f64 {
        self.today.and_then(|t| t.night()).map_or(self.ahead, |n| n.expected())
    }
}

/// None when the engine doesn't price him.
fn priced(nba_id: Option<i64>, prices: &Prices, sport: Sport, day: NaiveDate) -> Option<Worth> {
    let source = prices.source;
    let x = prices.player(nba_id)?;
    let from = day.max(source.known_from());
    let nights: Vec<NaiveDate> = match x.team.as_deref() {
        Some(team) => source.team_nights(team).iter().copied().filter(|&d| d >= from).collect(),
        None => Vec::new(),
    };
    let worth = |d: NaiveDate| (x.on)(d).night().map_or(0.0, |n| n.worth());
    let ahead =
        if nights.is_empty() { 0.0 } else { nights.iter().map(|&d| worth(d)).sum::<f64>() / nights.len() as f64 };
    let today = (nights.first() == Some(&day)).then(|| his_own((x.on)(day), sport));
    let out = Worth { today, ahead, start: None, starts: false };
    // A price that isn't a number orders nothing: the backend's value stands for him.
    (out.day().is_finite() && ahead.is_finite()).then_some(out)
}

/// Whether he is expected to start today, in a sport whose players take turns.
fn starts_today(id: Option<i64>, today: Option<ByKind>, prices: &Prices, req: &DayRequest) -> bool {
    let Some(((stat, id), today)) = req.sport.turn_stat().zip(id).zip(today) else { return false };
    let chance = |kind| start_on(prices, id, stat, req.day, &today, kind).map_or(0.0, |start| start.part.chance);
    let mut kinds = today.kinds().filter(|(kind, _)| !req.sport.plays_daily(*kind));
    kinds.any(|(kind, _)| chance(kind) >= STARTS)
}

/// A player's start of the board's day (`Worth::start`). One expected to cost points he sits out.
fn start_today(id: Option<i64>, today: Option<ByKind>, prices: &Prices, req: &DayRequest) -> Option<(usize, Today)> {
    let stat = &req.limit.as_ref()?.limit.stat;
    let (id, today) = id.zip(today)?;
    let found = today.kinds().filter(|(_, night)| night.value >= 0.0).find_map(|(kind, night)| {
        let start = start_on(prices, id, stat, req.day, &today, kind)?;
        let (part, night) = (start.part, night.expected());
        let made = Start { day: req.day, value: part.share * night, chance: part.chance, fixed: false };
        Some((kind, Today { start: made, gain: start.gain(night), mostly: part.mostly(), other: false }))
    });
    found
}

/// A start of a day after the board's: whose, and the slots he could make it in.
struct Later {
    player_id: i64,
    start: Start,
    slots: BTreeSet<i64>,
}

fn later_starts(req: &DayRequest, prices: &Prices, v: &Vocab) -> Vec<Later> {
    let Some((ahead, next)) = req.limit.as_ref().zip(req.day.succ_opt()) else { return Vec::new() };
    let of = |p: &DayPlayer| {
        let whole: BTreeSet<i64> = p.eligible_slot_ids.iter().copied().collect();
        let player_id = p.player_id;
        starts_of(prices, p.nba_id, &ahead.limit.stat, next, ahead.last_day)
            .into_iter()
            .map(move |(kind, start)| Later { player_id, start, slots: slots_of_kind(&whole, kind, req.sport, v) })
            .collect::<Vec<_>>()
    };
    req.players.iter().flat_map(of).collect()
}

/// Whether a player who pitches today could hit instead: he is in a hitter's slot, or there is one for him.
fn could_hit(i: usize, board: &[P], b: &Board) -> bool {
    let p = &board[i];
    let other = p.start.is_some_and(|his| his.other);
    if other && b.v.is_active(p.slot) {
        return true;
    }
    let hitting = if other { Some(p.clone()) } else { p.turned(b.v) };
    hitting.filter(|p| p.health(b.v) <= TIER_A2).is_some_and(|hitting| {
        let mut with = board.to_vec();
        with[i] = hitting.clone();
        find_path(&hitting, &with, b, None, true).is_some()
    })
}

/// Leaves out of the lineup who would start today, where the league's limit is better used on other starts
/// (`later`: those of the days after). Only as many count as the lineup has room for. Who is out, on IR or
/// `sitting` starts nothing, one whose game has begun is among those used, and one `pinned` to a pitcher's slot
/// starts whatever comes.
fn save_starts(
    board: &mut [P],
    ahead: &LimitAhead,
    day: NaiveDate,
    later: &[Later],
    pinned: &BTreeSet<i64>,
    sitting: &BTreeSet<i64>,
    b: &Board,
) {
    let v = b.v;
    let held = steer(board, pinned, sitting, v);
    let mut room = b.capacity.clone();
    for p in held.iter().filter(|p| p.locked && v.is_active(p.slot)) {
        room.entry(p.slot).and_modify(|n| *n -= 1);
    }
    let mut starts: Vec<Start> = Vec::new();
    let (mut today, mut whose) = (Vec::new(), Vec::new());
    for (i, p) in held.iter().enumerate() {
        let begun = board[i].locked;
        let Some(his) = p.start.filter(|_| !begun && p.slot != v.ir && !p.is_out(v)) else { continue };
        if p.locked {
            if v.is_active(p.slot) && !his.other {
                starts.push(Start { fixed: true, ..his.start });
            }
            continue;
        }
        let hits = could_hit(i, &held, b);
        // he hits: worth more that way, or as much and he isn't in a pitcher's slot (`turn` moves nobody for that)
        if hits && (his.gain < 0.0 || his.other && his.gain == 0.0) {
            continue;
        }
        let value = if hits { his.gain } else { his.start.value };
        let slots = if his.other { p.other.as_ref().map(|(slots, _)| slots) } else { Some(&p.eligible) };
        today.push((Start { value, ..his.start }, slots.cloned().unwrap_or_default()));
        whose.push((i, his));
    }
    let fixed = starts.len();
    let fits = with_room(&today, &room);
    starts.extend(today.iter().zip(&fits).filter(|(_, &fits)| fits).map(|((start, _), _)| *start));
    let on_ir: BTreeSet<i64> = board.iter().filter(|p| p.slot == v.ir).map(|p| p.id).collect();
    let mut by_day: BTreeMap<NaiveDate, Vec<(Start, BTreeSet<i64>)>> = BTreeMap::new();
    for l in later.iter().filter(|l| !on_ir.contains(&l.player_id)) {
        by_day.entry(l.start.day).or_default().push((l.start, l.slots.clone()));
    }
    for of_day in by_day.values() {
        let fits = with_room(of_day, &b.capacity);
        starts.extend(of_day.iter().zip(fits).filter(|(_, fits)| *fits).map(|((start, _), _)| *start));
    }
    let made = best_use(&starts, &ahead.limit, day).made;
    // with starts for everybody nobody has to sit
    if made.iter().all(|&made| made == 1.0) {
        return;
    }
    let why = if ahead.limit.open_today() { "other starts are worth more" } else { "no starts left" };
    let mut made = made.into_iter().skip(fixed);
    for ((i, his), fits) in whose.into_iter().zip(fits) {
        // one there is no room for would only take the place of one who is to start
        let starts = fits && made.next().is_some_and(|made| made > 0.0);
        let p = &mut board[i];
        if starts || !his.mostly {
            continue;
        }
        if his.other {
            p.other = None;
            continue;
        }
        p.sits.get_or_insert(why);
        // one on the bench who hits too can still do that
        if let Some(turned) = p.turned(v).filter(|_| p.slot == v.bench) {
            *p = turned;
        }
    }
}

// ------------------------------------------------------------------ the answer

pub fn check(req: &DayRequest) -> Result<(), Refused> {
    let bad = |m: String| Err(Refused::new(BAD, m));
    if req.players.len() > MAX_PLAYERS {
        return bad(format!("at most {MAX_PLAYERS} players on a board"));
    }
    let r = &req.rules;
    if r.active.is_empty() || r.active.len() as i64 > MAX_SLOTS {
        return bad(format!("1 to {MAX_SLOTS} active slots"));
    }
    if r.active.contains(&r.bench) || r.active.contains(&r.ir) || r.bench == r.ir {
        return bad("the bench and IR are their own slots".into());
    }
    if req.slot_counts.len() as i64 > MAX_SLOTS || req.slot_counts.values().any(|&n| !(0..=MAX_SLOTS).contains(&n)) {
        return bad(format!("at most {MAX_SLOTS} slots of 0 to {MAX_SLOTS} each"));
    }
    let mut seen = BTreeSet::new();
    for p in &req.players {
        if !seen.insert(p.player_id) {
            return bad(format!("player {} is on the board twice", p.player_id));
        }
        if !p.value.is_finite() {
            return bad(format!("player {}'s value is not a number", p.player_id));
        }
        if p.eligible_slot_ids.len() as i64 > MAX_SLOTS {
            return bad(format!("player {} names too many slots", p.player_id));
        }
    }
    if let Some(w) = &req.weights {
        if w.len() > 64 || w.values().any(|x| !x.is_finite()) {
            return bad("weights must be at most 64 numbers".into());
        }
    }
    check_categories(req.categories.as_deref().unwrap_or_default(), BAD)?;
    if let Some(ahead) = &req.limit {
        ahead.limit.check(BAD)?;
        if ahead.last_day < req.day {
            return bad("the day is past the end of the matchup its limit is for".into());
        }
    }
    if req.fill.as_ref().is_some_and(|f| f.ir_first) && req.ir.is_none() {
        return bad("a fill on IR's board needs the IR ask".into());
    }
    Ok(())
}

/// The slots of a player that count for him as one kind of player, beside the bench and IR.
fn slots_of_kind(eligible: &BTreeSet<i64>, kind: usize, sport: Sport, v: &Vocab) -> BTreeSet<i64> {
    let slots = sport.slots();
    let his = |s: &i64| !v.is_active(*s) || slots.player_kind(*s) == kind;
    eligible.iter().copied().filter(his).collect()
}

/// A player's part of the board: his slots, what he is worth in them, and what the engine says of today.
fn on_board(p: &DayPlayer, sport: Sport, worth: Option<&Worth>, v: &Vocab) -> P {
    let mut out = P {
        id: p.player_id,
        name: p.name.clone(),
        slot: p.slot_id,
        eligible: p.eligible_slot_ids.iter().copied().collect(),
        has_game: p.has_game,
        status: None,
        previous: None,
        locked: p.locked,
        injured: p.injured,
        note: p.game_note.clone(),
        value: worth.map_or(p.value, Worth::day),
        ahead: worth.map_or(p.value, |w| w.ahead),
        idle: false,
        takes_turns: false,
        starts: worth.is_some_and(|w| w.starts),
        sits: None,
        start: None,
        other: None,
    };
    let slots = sport.slots();
    let today = worth.and_then(|w| w.today);
    let whole = out.eligible.clone();
    // a starter counts as the kind of slot he is in, and one on the bench as whom he is worth the most as
    let held = v.is_active(p.slot_id).then(|| slots.player_kind(p.slot_id));
    let best = today.and_then(|t| t.best());
    let kind = match best {
        Some((best, _)) => held.unwrap_or(best),
        None => slots.usual_kind(whole.iter().copied()),
    };
    out.eligible = slots_of_kind(&whole, kind, sport, v);
    out.takes_turns = !sport.plays_daily(kind);
    let Some(today) = today else { return out };
    let start = worth.and_then(|w| w.start).filter(|_| p.has_game);
    out.start = start.map(|(of, start)| Today { other: of != kind, ..start });
    match today.in_kind(kind) {
        Some(night) => {
            out.value = night.expected();
            out.sits = (out.value < 0.0).then_some("expected to cost points");
        }
        None => {
            out.idle = p.has_game;
            out.has_game = false;
            // what he does in the other kind's slots isn't worth anything in his
            out.value = if best.is_some() { 0.0 } else { out.value };
        }
    }
    for (k, night) in today.kinds().filter(|&(k, _)| k != kind && p.has_game) {
        out.other = Some((slots_of_kind(&whole, k, sport, v), night.expected()));
    }
    out
}

fn board_of(req: &DayRequest, statuses: Statuses, worth: &BTreeMap<i64, Worth>, v: &Vocab) -> Vec<P> {
    req.players
        .iter()
        .map(|p| {
            let (status, previous) = match (statuses, &p.verdict) {
                (Statuses::Verdicts, Some(s)) => (s.status.clone(), s.previous.clone()),
                _ => (p.status.clone(), None),
            };
            P { status, previous, ..on_board(p, req.sport, worth.get(&p.player_id), v) }
        })
        .collect()
}

/// The plans asked of one board. `source` prices the players (None: no engine state, so every
/// player keeps the backend's value).
pub fn answer(req: &DayRequest, source: Option<&dyn Source>) -> Result<DayAnswer, Refused> {
    check(req)?;
    let v = Vocab::of(&req.rules);
    let b = Board::new(&v, &req.slot_counts);

    let none = BTreeMap::new();
    let scoring = match (&req.weights, req.categories.as_deref()) {
        (None, None) if req.position_weights.is_empty() => None,
        (w, cats) => {
            let w = w.as_ref().unwrap_or(&none);
            Some(scoring_for(req.sport, w, &req.position_weights, cats, source, BAD)?)
        }
    };
    let prices = source.zip(scoring.as_ref()).map(|(s, scoring)| Prices::under(s, scoring));
    let mut priced_by: BTreeMap<i64, Worth> = BTreeMap::new();
    let mut values = Vec::with_capacity(req.players.len());
    for p in &req.players {
        let found = prices.as_ref().and_then(|prices| {
            let worth = priced(p.nba_id, prices, req.sport, req.day)?;
            let start = start_today(p.nba_id, worth.today, prices, req);
            Some(Worth { start, starts: starts_today(p.nba_id, worth.today, prices, req), ..worth })
        });
        let (day, ahead) = found.map_or((p.value, p.value), |w| (w.day(), w.ahead));
        priced_by.extend(found.map(|w| (p.player_id, w)));
        values.push(Value {
            player_id: p.player_id,
            day: crate::round(day, 2),
            ahead: crate::round(ahead, 2),
            projected: found.is_some(),
        });
    }

    let espn = board_of(req, Statuses::Espn, &priced_by, &v);
    let verdicts = board_of(req, Statuses::Verdicts, &priced_by, &v);
    let on = |s: Statuses| if s == Statuses::Espn { &espn } else { &verdicts };

    // the starts of the days after, for a league that limits them
    let later = prices.as_ref().map_or_else(Vec::new, |prices| later_starts(req, prices, &v));
    let save = |board: &mut [P], pinned: &BTreeSet<i64>, sitting: &BTreeSet<i64>| {
        if let Some(ahead) = &req.limit {
            save_starts(board, ahead, req.day, &later, pinned, sitting, &b);
        }
    };

    let pinned: BTreeSet<i64> = req.pinned.iter().copied().collect();
    let sitting: BTreeSet<i64> = req.sitting.iter().copied().collect();
    let ir = req.ir.as_ref().map(|ask| {
        // who comes back from IR is weighed beside the others, as one on the bench
        let back = |p: &P| p.slot == v.ir && !p.locked && !p.ir_eligible(&v);
        let bench = |p: &P| if back(p) { P { slot: v.bench, ..p.clone() } } else { p.clone() };
        let mut board: Vec<P> = espn.iter().map(bench).collect();
        save(&mut board, &pinned, &sitting);
        for (p, was) in board.iter_mut().zip(&espn).filter(|(_, was)| back(was)) {
            p.slot = was.slot;
        }
        plan_ir(&board, &b, &plays_today(on(ask.playing), &v))
    });
    let fill = req.fill.as_ref().map(|ask| {
        let mut board = on(ask.statuses).clone();
        if ask.ir_first {
            board = ir_first(&board, ir.as_deref().unwrap_or(&[]), &v);
        }
        save(&mut board, &pinned, &sitting);
        plan_fill(&steer(&board, &pinned, &sitting, &v), &b)
    });
    let reaction = req.reaction.as_ref().map(|ask| {
        let mut board = on(ask.statuses).clone();
        save(&mut board, &BTreeSet::new(), &BTreeSet::new());
        plan_reaction(&board, &b, ask.trigger_player_id)
    });
    Ok(DayAnswer { values, fill, ir, reaction })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            active: (0..12).collect(),
            bench: 12,
            ir: 13,
            untouchable: vec![14, 15],
            out: ["OUT", "O", "IL", "IL+", "SUSPENSION", "INJURY_RESERVE"].map(String::from).to_vec(),
            ir_statuses: ["OUT", "O", "IL", "IL+", "INJURY_RESERVE"].map(String::from).to_vec(),
            doubtful: vec!["DOUBTFUL".into()],
        }
    }

    fn player(id: i64, slot: i64, eligible: &[i64], has_game: bool, value: f64) -> DayPlayer {
        DayPlayer {
            player_id: id,
            nba_id: None,
            name: format!("P{id}"),
            slot_id: slot,
            eligible_slot_ids: eligible.to_vec(),
            has_game,
            locked: false,
            injured: false,
            game_note: has_game.then(|| "vs LAL".to_string()),
            status: None,
            verdict: None,
            value,
        }
    }

    fn request(players: Vec<DayPlayer>, counts: &[(i64, i64)]) -> DayRequest {
        DayRequest {
            day: NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(),
            sport: Sport::default(),
            weights: None,
            position_weights: PositionWeights::new(),
            categories: None,
            rules: rules(),
            slot_counts: counts.iter().copied().collect(),
            players,
            pinned: vec![],
            sitting: vec![],
            limit: None,
            fill: Some(FillAsk { statuses: Statuses::Espn, ir_first: false }),
            ir: None,
            reaction: None,
        }
    }

    #[test]
    fn a_bench_player_with_a_game_takes_a_starter_without_one() {
        // PG (0) held by a player with no game; the bench player can play PG.
        let req = request(
            vec![player(1, 0, &[0, 12, 13], false, 30.0), player(2, 12, &[0, 12, 13], true, 10.0)],
            &[(0, 1), (12, 3), (13, 1)],
        );
        let plan = answer(&req, None).unwrap().fill.unwrap();
        assert_eq!(plan.moves.len(), 2);
        assert_eq!(
            plan.moves[0],
            Move { player_id: 2, from_slot_id: 12, to_slot_id: 0, role: "start".into(), note: Some("vs LAL".into()) }
        );
        assert_eq!(plan.moves[1].role, "bench");
        assert_eq!(plan.moves[1].note.as_deref(), Some("no game today"));
        assert_eq!(plan.summary, "2 move(s): start P2, bench P1 (no game today)");
    }

    #[test]
    fn a_category_board_without_an_engine_keeps_its_values() {
        let mut req = request(
            vec![player(1, 0, &[0, 12, 13], false, 30.0), player(2, 12, &[0, 12, 13], true, 10.0)],
            &[(0, 1), (12, 3), (13, 1)],
        );
        req.categories = Some(vec![Category::count("pts", true)]);
        let a = answer(&req, None).unwrap();
        assert_eq!(
            a.values.iter().map(|v| (v.day, v.projected)).collect::<Vec<_>>(),
            vec![(30.0, false), (10.0, false)]
        );
        // a league scores points or categories
        req.weights = Some([("pts".to_string(), 1.0)].into_iter().collect());
        assert_eq!(answer(&req, None).unwrap_err().code, BAD);
    }

    #[test]
    fn a_shift_opens_a_slot_the_filler_can_reach() {
        // PG-only bench player; the PG (0) holder can shift to G (2), whose holder has no game.
        let req = request(
            vec![
                player(1, 0, &[0, 2, 12], true, 20.0),
                player(2, 2, &[2, 12], false, 25.0),
                player(3, 12, &[0, 12], true, 15.0),
            ],
            &[(0, 1), (2, 1), (12, 3)],
        );
        let plan = answer(&req, None).unwrap().fill.unwrap();
        let roles: Vec<(&str, i64, i64, i64)> =
            plan.moves.iter().map(|m| (m.role.as_str(), m.player_id, m.from_slot_id, m.to_slot_id)).collect();
        assert_eq!(roles, vec![("start", 3, 12, 0), ("shift", 1, 0, 2), ("bench", 2, 2, 12)]);
    }

    #[test]
    fn a_player_two_chains_move_is_sent_once() {
        // yoyo mama's Friday (Dec 18): UT held by a guard with no game, F by a forward who is out.
        // The wing fills first and takes UT (the worse holder sits); the guard can only reach UT, so
        // the wing shifts to F for him. Planned chain by chain that moved the wing twice, and ESPN's
        // writer refused the whole lineup ("player appears in more than one move").
        let mut boozer = player(4, 6, &[3, 4, 6, 9, 10, 11, 12, 13], true, 20.0);
        boozer.status = Some("OUT".into());
        let req = request(
            vec![
                player(1, 11, &[0, 1, 5, 11, 12, 13], false, 40.0), // Maxey, no game
                boozer,
                player(2, 12, &[1, 2, 5, 6, 7, 8, 11, 12, 13], true, 35.0), // Barrett
                player(3, 12, &[0, 1, 5, 11, 12, 13], true, 30.0),          // VanVleet
            ],
            &[(6, 1), (11, 1), (12, 3), (13, 1)],
        );
        let plan = answer(&req, None).unwrap().fill.unwrap();
        let moves: Vec<(&str, i64, i64, i64)> =
            plan.moves.iter().map(|m| (m.role.as_str(), m.player_id, m.from_slot_id, m.to_slot_id)).collect();
        assert_eq!(moves, vec![("start", 2, 12, 6), ("bench", 1, 11, 12), ("start", 3, 12, 11), ("bench", 4, 6, 12)]);
        assert_eq!(plan.moves[0].note.as_deref(), Some("vs LAL"));
        assert_eq!(plan.moves[1].note.as_deref(), Some("no game today"));
        assert_eq!(plan.moves[3].note.as_deref(), Some("OUT"));
        assert_eq!(plan.summary, "4 move(s): start P2, start P3, bench P1 (no game today), bench P4 (OUT)");
    }

    #[test]
    fn net_drops_a_player_who_ends_where_he_stood() {
        let mv = |id: i64, from: i64, to: i64, role: &str| Move {
            player_id: id,
            from_slot_id: from,
            to_slot_id: to,
            role: role.into(),
            note: None,
        };
        let netted = net(vec![mv(1, 0, 5, "shift"), mv(2, 12, 0, "start"), mv(1, 5, 0, "shift")], 12);
        assert_eq!(netted, vec![mv(2, 12, 0, "start")]);
    }

    #[test]
    fn the_higher_priced_bench_player_fills_first() {
        let req = request(
            vec![
                player(1, 0, &[0, 12], false, 0.0),
                player(2, 12, &[0, 12], true, 10.0),
                player(3, 12, &[0, 12], true, 12.0),
            ],
            &[(0, 1), (12, 3)],
        );
        let plan = answer(&req, None).unwrap().fill.unwrap();
        assert_eq!(plan.moves[0].player_id, 3);
        // the other one has nowhere to go: every slot he could reach holds someone as good
        assert!(plan.unfilled.is_empty());
    }

    #[test]
    fn a_pinned_player_stays_and_a_sitting_one_makes_way() {
        let mut req =
            request(vec![player(1, 0, &[0, 12], false, 0.0), player(2, 12, &[0, 12], true, 10.0)], &[(0, 1), (12, 3)]);
        req.pinned = vec![1];
        assert!(answer(&req, None).unwrap().fill.unwrap().moves.is_empty());
        let mut req =
            request(vec![player(1, 0, &[0, 12], true, 30.0), player(2, 12, &[0, 12], true, 10.0)], &[(0, 1), (12, 3)]);
        req.sitting = vec![1];
        let plan = answer(&req, None).unwrap().fill.unwrap();
        assert_eq!(plan.moves[1].note.as_deref(), Some("OUT"));
    }

    #[test]
    fn ir_takes_the_injured_who_sit_and_ir_first_keeps_them_off_the_fill() {
        let mut hurt = player(2, 12, &[0, 12, 13], true, 40.0);
        hurt.status = Some("OUT".into());
        hurt.injured = true;
        let mut req = request(
            vec![player(1, 0, &[0, 12, 13], false, 5.0), hurt, player(3, 12, &[0, 12, 13], false, 8.0)],
            &[(0, 1), (12, 3), (13, 1)],
        );
        req.ir = Some(IrAsk { playing: Statuses::Verdicts });
        req.fill = Some(FillAsk { statuses: Statuses::Verdicts, ir_first: true });
        let a = answer(&req, None).unwrap();
        let ir = a.ir.unwrap();
        assert_eq!(ir.len(), 1);
        assert_eq!(ir[0].kind, "ir_in");
        assert_eq!(ir[0].mv.as_ref().unwrap().note.as_deref(), Some("OUT"));
        // headed to IR, he doesn't start over the PG with no game
        assert!(a.fill.unwrap().moves.is_empty());
    }

    #[test]
    fn a_verdict_upgrade_starts_the_doubtful_player() {
        let mut p = player(2, 12, &[0, 12], true, 10.0);
        p.status = Some("OUT".into());
        p.verdict = Some(StatusIn { status: Some("DOUBTFUL".into()), previous: Some("OUT".into()) });
        let mut starter = player(1, 0, &[0, 12], true, 20.0);
        starter.status = Some("DOUBTFUL".into());
        let mut req = request(vec![starter, p], &[(0, 1), (12, 3)]);
        req.fill = None;
        req.reaction = Some(ReactionAsk { trigger_player_id: 2, statuses: Statuses::Verdicts });
        let plan = answer(&req, None).unwrap().reaction.unwrap();
        assert_eq!(plan.moves[0].player_id, 2);
        assert_eq!(plan.moves[0].role, "start");
        // on ESPN's word alone he is out, and an out player never displaces a doubtful one
        req.reaction = Some(ReactionAsk { trigger_player_id: 2, statuses: Statuses::Espn });
        assert!(answer(&req, None).unwrap().reaction.unwrap().moves.is_empty());
    }

    #[test]
    fn a_bad_board_is_refused() {
        let mut req = request(vec![player(1, 0, &[0], true, f64::NAN)], &[(0, 1)]);
        assert_eq!(answer(&req, None).unwrap_err().code, BAD);
        req.players = vec![player(1, 0, &[0], true, 1.0), player(1, 12, &[0], true, 1.0)];
        assert_eq!(answer(&req, None).unwrap_err().code, BAD);
        req.players = vec![player(1, 0, &[0], true, 1.0)];
        req.fill = Some(FillAsk { statuses: Statuses::Espn, ir_first: true });
        assert_eq!(answer(&req, None).unwrap_err().code, BAD);
    }
}
