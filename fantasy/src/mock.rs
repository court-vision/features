//! The Draft lab's mock seats: who each empty seat takes, so a room can be driven end to end
//! without anyone else in it (step 5b of the "Facts in Python, processing in Rust" plan; the
//! backend's `services/draft_mock_service.simulate`, ported).
//!
//! Each seat takes the best available by where the market expects a player to go (`order_key`:
//! his ADP, else ESPN's rank; in season ESPN's rank that morning), with a small preference for
//! reaching a few names down the board, and never past a hard position cap. There is no
//! roster-need model: the seats are a clock, not opponents. Only in a sport where no slot takes
//! everybody, as in baseball, does a seat leave a player its lineup and bench have no spot for, since
//! it would end with no catcher. With no market snapshot the queue is
//! our own board, in `cv_rank` order (`draft::build_pool`).
//!
//! Two promises the room's copy makes, kept here:
//!
//! 1. **Deterministic per pick.** The draw for a pick is a function of the room and the pick number
//!    alone (`draw`), so advancing a room turn by turn makes exactly the draft advancing it in one
//!    call would, and a mock replays identically. The draw is the one the backend's Python made:
//!    the first `random()` of CPython's Mersenne Twister, seeded with the 64-bit BLAKE2b digest of
//!    `"{SEED_NAMESPACE}:{session}:{pick}"`. Rooms drafted before this module replay pick for pick.
//! 2. **A cap stops the run; it is never breached.** If every remaining player would break the
//!    caps of the seat on the clock, the run stops there and says so.
//!
//! The backend sends the turns to play (it owns the draft's geometry: whose pick each number is,
//! which are already spent, where my next turn is) and writes the picks. Pure.

use std::collections::{BTreeMap, BTreeSet};

use engine::pyfloat;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use crate::congestion::active_slots;
use crate::draft::{
    bad, build_pool, check, check_slots, lineup_of, Caps, DraftRequest, Live, PersonIn, MAX_PICKS, MAX_TEAMS,
};
use crate::seat::seat;
use crate::week::source::admits;
use crate::Refused;

/// Reseeding namespace: bumping it reseeds every mock, on purpose ("the autopicker changed, old
/// mocks will not replay").
pub const SEED_NAMESPACE: &str = "court-vision/draft-mock/v1";
/// How far past the best available a seat will reach, and how sharply the preference decays:
/// about 43% on the top of the board and 6% on the fifth name.
const REACH_DECAY: f64 = 0.6;
pub const REACH_DEPTH: usize = 5;
/// More candidates than any queue holds.
const MAX_CANDIDATES: usize = 20_000;

// ---- the draw ----------------------------------------------------------------------------------

const BLAKE2B_IV: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

const BLAKE2B_SIGMA: [[usize; 16]; 12] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
];

fn blake2b_compress(h: &mut [u64; 8], block: &[u8; 128], counted: u128, last: bool) {
    let mut m = [0u64; 16];
    for (word, bytes) in m.iter_mut().zip(block.as_chunks::<8>().0) {
        *word = u64::from_le_bytes(*bytes);
    }
    let mut v = [0u64; 16];
    v[..8].copy_from_slice(h);
    v[8..].copy_from_slice(&BLAKE2B_IV);
    v[12] ^= counted as u64;
    v[13] ^= (counted >> 64) as u64;
    if last {
        v[14] = !v[14];
    }
    let mut mix = |a: usize, b: usize, c: usize, d: usize, x: u64, y: u64| {
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
        v[d] = (v[d] ^ v[a]).rotate_right(32);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = (v[b] ^ v[c]).rotate_right(24);
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
        v[d] = (v[d] ^ v[a]).rotate_right(16);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = (v[b] ^ v[c]).rotate_right(63);
    };
    for s in &BLAKE2B_SIGMA {
        mix(0, 4, 8, 12, m[s[0]], m[s[1]]);
        mix(1, 5, 9, 13, m[s[2]], m[s[3]]);
        mix(2, 6, 10, 14, m[s[4]], m[s[5]]);
        mix(3, 7, 11, 15, m[s[6]], m[s[7]]);
        mix(0, 5, 10, 15, m[s[8]], m[s[9]]);
        mix(1, 6, 11, 12, m[s[10]], m[s[11]]);
        mix(2, 7, 8, 13, m[s[12]], m[s[13]]);
        mix(3, 4, 9, 14, m[s[14]], m[s[15]]);
    }
    for i in 0..8 {
        h[i] ^= v[i] ^ v[i + 8];
    }
}

/// `int.from_bytes(hashlib.blake2b(data, digest_size=8).digest(), "big")`: BLAKE2b (RFC 7693) with
/// no key and an eight-byte digest.
pub fn blake2b_64(data: &[u8]) -> u64 {
    let mut h = BLAKE2B_IV;
    h[0] ^= 0x0101_0000 ^ 8;
    let mut counted = 0u128;
    let mut rest = data;
    // every block but the last; an empty message is one block of zeros
    while rest.len() > 128 {
        let (block, tail) = rest.split_at(128);
        counted += 128;
        blake2b_compress(&mut h, block.try_into().expect("a full block"), counted, false);
        rest = tail;
    }
    let mut block = [0u8; 128];
    block[..rest.len()].copy_from_slice(rest);
    counted += rest.len() as u128;
    blake2b_compress(&mut h, &block, counted, true);
    // the digest is the state's first bytes, little-endian; Python reads them as one big-endian number
    u64::from_be_bytes(h[0].to_le_bytes())
}

/// CPython's `random.Random(seed).random()` for a non-negative integer seed: MT19937 seeded by
/// `init_by_array` over the seed's 32-bit words (least significant first), and one 53-bit draw.
pub fn first_random(seed: u64) -> f64 {
    const N: usize = 624;
    const M: usize = 397;
    let mut mt = [0u32; N];
    mt[0] = 19_650_218;
    for i in 1..N {
        mt[i] = 1_812_433_253u32.wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_add(i as u32);
    }
    let key: Vec<u32> = if seed >> 32 == 0 { vec![seed as u32] } else { vec![seed as u32, (seed >> 32) as u32] };
    let (mut i, mut j) = (1usize, 0usize);
    for _ in 0..N.max(key.len()) {
        mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1_664_525))
            .wrapping_add(key[j])
            .wrapping_add(j as u32);
        i += 1;
        j += 1;
        if i >= N {
            mt[0] = mt[N - 1];
            i = 1;
        }
        if j >= key.len() {
            j = 0;
        }
    }
    for _ in 0..N - 1 {
        mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1_566_083_941)).wrapping_sub(i as u32);
        i += 1;
        if i >= N {
            mt[0] = mt[N - 1];
            i = 1;
        }
    }
    mt[0] = 0x8000_0000;
    // one twist, then the first two outputs
    for k in 0..N {
        let y = (mt[k] & 0x8000_0000) | (mt[(k + 1) % N] & 0x7fff_ffff);
        mt[k] = mt[(k + M) % N] ^ (y >> 1) ^ if y & 1 == 1 { 0x9908_b0df } else { 0 };
    }
    let temper = |mut y: u32| {
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    };
    let a = (temper(mt[0]) >> 5) as f64;
    let b = (temper(mt[1]) >> 6) as f64;
    (a * 67_108_864.0 + b) * (1.0 / 9_007_199_254_740_992.0)
}

/// The draw for one pick: a function of the room and the pick number alone.
pub fn draw(session_id: i64, overall_pick: i64) -> f64 {
    first_random(blake2b_64(format!("{SEED_NAMESPACE}:{session_id}:{overall_pick}").as_bytes()))
}

/// Which of the top `count` eligible candidates a seat takes, for one draw. The weights
/// renormalize when fewer than `REACH_DEPTH` remain, so the last picks of a draft are still a
/// choice.
pub fn reach_index(draw: f64, count: usize) -> usize {
    if count <= 1 {
        return 0;
    }
    let weights: Vec<f64> = (0..count.min(REACH_DEPTH)).map(|k| pyfloat::pow(REACH_DECAY, k as f64)).collect();
    let target = draw * pyfloat::sum(weights.iter().copied());
    let mut cumulative = 0.0;
    for (index, weight) in weights.iter().enumerate() {
        cumulative += weight;
        if target < cumulative {
            return index;
        }
    }
    weights.len() - 1
}

// ---- the run -----------------------------------------------------------------------------------

/// One pick to make: its number and the seat on the clock.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[schemars(rename = "MockTurn")]
pub struct Turn {
    pub overall_pick: i64,
    #[serde(default)]
    pub seat: Option<i64>,
}

/// One draftable player as the seats see him: where the market expects him to go, lower sooner.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[schemars(rename = "MockCandidateIn")]
pub struct CandidateIn {
    pub player_id: i64,
    pub order_key: f64,
}

/// `POST /v1/draft/mock`.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
pub struct MockRequest {
    /// The sport the league plays; basketball when it isn't said.
    #[serde(default)]
    pub sport: Sport,
    pub session_id: i64,
    /// The picks to make, in order: from the front to where the run should stop, the spent ones
    /// (keepers, picks already recorded) left out.
    pub turns: Vec<Turn>,
    /// Seat -> the players it already holds.
    #[serde(default)]
    pub seats: BTreeMap<i64, Vec<i64>>,
    /// Hard caps by primary position.
    #[serde(default)]
    pub position_limits: BTreeMap<String, i64>,
    /// The league's lineup, its bench included. Read only in a sport where no slot takes everybody, for a seat to draft
    /// a team that can fill it; the sport's usual one when it isn't sent.
    #[serde(default)]
    pub roster_slots: Vec<(String, i64)>,
    /// Each player's primary and coarse position: what a cap counts. And his slots, where `roster_slots` is read.
    #[serde(default)]
    pub people: Vec<PersonIn>,
    /// The market's queue, everyone already drafted left out. None with no market snapshot: the
    /// queue is then `board`'s pool in our own order.
    #[serde(default)]
    pub candidates: Option<Vec<CandidateIn>>,
    /// Everyone already drafted: left out of our own board's queue.
    #[serde(default)]
    pub drafted: Vec<i64>,
    /// The room's board facts, sent only with no market snapshot.
    #[serde(default)]
    pub board: Option<DraftRequest>,
}

/// One pick made.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MockPick {
    pub overall_pick: i64,
    pub player_id: i64,
}

/// A run that stopped before its last turn.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "MockStopped")]
pub struct Stopped {
    /// The first pick not made.
    pub at: i64,
    /// cap_blocked | pool_exhausted
    pub reason: &'static str,
    /// The seat a cap stop was for.
    pub seat: Option<i64>,
}

/// The picks the room's empty seats made.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MockAnswer {
    pub picks: Vec<MockPick>,
    /// None when every turn was played.
    pub stopped: Option<Stopped>,
    /// The seats drafted by our own board: there was no market to draft by.
    pub by_value: bool,
    /// The morning of the live projection that priced our own board, when it ordered the queue.
    pub live_as_of: Option<chrono::NaiveDate>,
}

/// The lineup a seat drafts for, where a team could be drafted that can't fill it.
///
/// Anybody can start somewhere in basketball, so a seat there just takes the best. In baseball the best left are as
/// likely the twelfth pitcher as the first catcher, and a seat that took them would be no draft to practise against.
struct Needs<'a> {
    sport: Sport,
    starting: Vec<String>,
    bench: usize,
    people: &'a BTreeMap<i64, &'a PersonIn>,
}

impl Needs<'_> {
    fn of<'a>(
        sport: Sport,
        roster_slots: &[(String, i64)],
        people: &'a BTreeMap<i64, &'a PersonIn>,
    ) -> Option<Needs<'a>> {
        if sport.anyones_slot().is_some() {
            return None;
        }
        let lineup = lineup_of(sport, roster_slots);
        let bench = sport.slots().name(sport.slots().bench());
        let spots = lineup.iter().filter(|(slot, _)| *slot == bench).map(|(_, n)| (*n).clamp(0, 64) as usize).sum();
        Some(Needs { sport, starting: active_slots(&lineup), bench: spots, people })
    }

    /// The seats he can start in.
    fn seats(&self, id: i64) -> Vec<usize> {
        let person = self.people.get(&id);
        let (own, position) = (person.and_then(|p| p.slots.as_ref()), person.and_then(|p| p.primary.as_ref()));
        let his = |slot: &String| match own.filter(|slots| !slots.is_empty()) {
            Some(slots) => slots.contains(slot),
            None => position.is_some_and(|position| admits(self.sport, slot, position)),
        };
        (0..self.starting.len()).filter(|i| his(&self.starting[*i])).collect()
    }

    /// Who on the seat on the clock's roster starts where, and whether its bench has a spot yet.
    fn on(&self, roster: &BTreeSet<i64>) -> Spots {
        let mut seats: Vec<Vec<usize>> = roster.iter().map(|id| self.seats(*id)).collect();
        let mut owner = vec![None; self.starting.len()];
        let all = owner.len();
        let started = (0..seats.len()).filter(|i| seat(*i, &seats, &mut owner, &mut vec![false; all])).count();
        let benched = roster.len() - started;
        // his own place among them, whoever he is
        seats.push(Vec::new());
        Spots { anybody: benched < self.bench || roster.len() >= all + self.bench, seats, owner }
    }
}

/// What a seat's roster leaves open.
struct Spots {
    /// There is a spot for whoever comes: on the bench, or past it, in a draft of more rounds than the league has spots.
    anybody: bool,
    seats: Vec<Vec<usize>>,
    owner: Vec<Option<usize>>,
}

impl Spots {
    /// Whether one who can start in `his` seats has a spot.
    fn take(&mut self, his: Vec<usize>) -> bool {
        if self.anybody {
            return true;
        }
        let i = self.seats.len() - 1;
        self.seats[i] = his;
        seat(i, &self.seats, &mut self.owner.clone(), &mut vec![false; self.owner.len()])
    }
}

/// Play the turns. `live` is the engine's rows when its state can price `board` (only read with no
/// market queue).
pub fn simulate(req: &MockRequest, live: Option<&Live>) -> Result<MockAnswer, Refused> {
    if req.turns.len() > MAX_PICKS || req.seats.len() > MAX_TEAMS as usize {
        return Err(bad("more picks than a draft makes"));
    }
    if req.seats.values().map(Vec::len).sum::<usize>() > MAX_PICKS || req.drafted.len() > MAX_PICKS {
        return Err(bad("more picks than a draft makes"));
    }
    if req.people.len() > MAX_CANDIDATES || req.candidates.as_ref().is_some_and(|c| c.len() > MAX_CANDIDATES) {
        return Err(bad("more players than a queue holds"));
    }
    check_slots(&req.roster_slots)?;
    if req.turns.windows(2).any(|pair| pair[0].overall_pick >= pair[1].overall_pick) {
        return Err(bad("the turns are not in pick order"));
    }
    let people: BTreeMap<i64, &PersonIn> = req.people.iter().map(|p| (p.player_id, p)).collect();

    // the queue, in draft order
    let mut live_as_of = None;
    let queue: Vec<i64> = match (&req.candidates, &req.board) {
        (Some(candidates), _) => {
            if candidates.iter().any(|c| !c.order_key.is_finite()) {
                return Err(bad("a place in the queue is not a number"));
            }
            // ties break on the player's id: equal-ranked players in whatever order they were
            // read would make a mock replay differently
            let mut sorted: Vec<&CandidateIn> = candidates.iter().collect();
            sorted.sort_by(|a, b| a.order_key.total_cmp(&b.order_key).then(a.player_id.cmp(&b.player_id)));
            sorted.into_iter().map(|c| c.player_id).collect()
        }
        (None, Some(board)) => {
            check(board, live)?;
            let known: BTreeMap<i64, &PersonIn> = board.people.iter().map(|p| (p.player_id, p)).collect();
            let pool = build_pool(board, live, &known)?;
            live_as_of = pool.live_meta.as_ref().map(|(as_of, _)| *as_of);
            let drafted: BTreeSet<i64> = req.drafted.iter().copied().collect();
            pool.entries.iter().map(|v| v.id).filter(|id| !drafted.contains(id)).collect()
        }
        (None, None) => return Err(bad("a mock needs the market's queue or the room's board")),
    };

    let needs = Needs::of(req.sport, &req.roster_slots, &people);
    let mut rosters: BTreeMap<i64, BTreeSet<i64>> =
        req.seats.iter().map(|(seat, ids)| (*seat, ids.iter().copied().collect())).collect();
    let nobody = BTreeSet::new();
    let mut taken: BTreeSet<i64> = BTreeSet::new();
    let mut head = 0usize;
    let mut picks: Vec<MockPick> = Vec::with_capacity(req.turns.len());
    let mut stopped = None;
    for turn in &req.turns {
        let roster = turn.seat.and_then(|seat| rosters.get(&seat)).unwrap_or(&nobody);
        let caps = Caps::new(&req.position_limits, roster, &people);
        // the window is the top eligible names, so a reach never lands on a player this seat
        // can't draft
        let mut eligible: Vec<i64> = Vec::with_capacity(REACH_DEPTH);
        let mut spots = needs.as_ref().map(|needs| (needs, needs.on(roster)));
        // those its caps allow and its lineup has no spot for: taken only when there is nobody else
        let mut spare: Vec<i64> = Vec::new();
        let mut any_left = false;
        for id in &queue[head..] {
            if taken.contains(id) {
                continue;
            }
            any_left = true;
            if caps.blocked(people.get(id).copied()) {
                continue;
            }
            if spots.as_mut().is_some_and(|(needs, spots)| !spots.take(needs.seats(*id))) {
                spare.push(*id);
                continue;
            }
            eligible.push(*id);
            if eligible.len() == REACH_DEPTH {
                break;
            }
        }
        if eligible.is_empty() {
            spare.truncate(REACH_DEPTH);
            eligible = spare;
        }
        if eligible.is_empty() {
            stopped = Some(Stopped {
                at: turn.overall_pick,
                reason: if any_left { "cap_blocked" } else { "pool_exhausted" },
                seat: turn.seat.filter(|_| any_left),
            });
            break;
        }
        let chosen = eligible[reach_index(draw(req.session_id, turn.overall_pick), eligible.len())];
        picks.push(MockPick { overall_pick: turn.overall_pick, player_id: chosen });
        taken.insert(chosen);
        if let Some(seat) = turn.seat {
            rosters.entry(seat).or_default().insert(chosen);
        }
        // step over what has been taken off the head; a player capped for this seat stays in the
        // queue for the next one
        while head < queue.len() && taken.contains(&queue[head]) {
            head += 1;
        }
    }
    Ok(MockAnswer { picks, stopped, by_value: req.candidates.is_none(), live_as_of })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG_128: u64 = 0xc2d1_3df1_b661_7e82;
    const LONG_129: u64 = 0xf667_e47a_6d53_50a6;
    const LONG_300: u64 = 0x5729_83d1_50ac_98cb;

    #[test]
    fn the_digest_is_blake2bs() {
        // hashlib.blake2b(data, digest_size=8), read big-endian
        assert_eq!(blake2b_64(b""), 0xe4a6_a057_7479_b2b4);
        assert_eq!(blake2b_64(b"abc"), 0xd8bb_14d8_33d5_9559);
    }

    #[test]
    fn a_long_message_spans_blocks() {
        // bytes(i % 251 for i in range(n)) for n = 128, 129, 300
        let data: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(blake2b_64(&data[..128]), LONG_128);
        assert_eq!(blake2b_64(&data[..129]), LONG_129);
        assert_eq!(blake2b_64(&data), LONG_300);
    }

    #[test]
    fn the_first_draw_is_pythons() {
        // random.Random(seed).random()
        for (seed, expected) in [
            (0u64, 0.8444218515250481),
            (1, 0.13436424411240122),
            (4_294_967_295, 0.6353574441341173),
            (4_294_967_296, 0.11299430095636409),
            (u64::MAX, 0.021825695401270107),
            (1_234_567_890_123_456_789, 0.8540990887769795),
        ] {
            assert_eq!(first_random(seed), expected, "seed {seed}");
        }
    }

    #[test]
    fn a_pick_s_draw_is_the_one_the_backend_made() {
        // mock_rng(session_id, overall_pick).random() in services/draft_mock_service.py
        assert_eq!(draw(7, 2), 0.37818992118508543);
        assert_eq!(draw(7, 3), 0.04852546460015972);
        assert_eq!(draw(8, 3), 0.39875349946870087);
    }

    #[test]
    fn a_seat_reaches_by_the_weights() {
        // one candidate is no choice; the weights renormalize below the full depth
        assert_eq!(reach_index(0.99, 1), 0);
        assert_eq!(reach_index(0.0, 5), 0);
        // 1 / 2.3056 = 0.4337...: the top of the board
        assert_eq!(reach_index(0.43, 5), 0);
        assert_eq!(reach_index(0.44, 5), 1);
        assert_eq!(reach_index(0.999999, 5), 4);
        assert_eq!(reach_index(0.62, 2), 0);
        assert_eq!(reach_index(0.63, 2), 1);
    }
}
