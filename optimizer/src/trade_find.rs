//! The trade finder: every 1-for-1, 2-for-1 and 1-for-2 trade with every other roster, each side
//! valued as what its lineups gain over the window, and the ones both sides gain from kept.
//!
//! A port of the backend's `services/league_moves.find_trades` search, built to give the same trades
//! for the same input, to the last bit of every number. The reasoning is documented there (as
//! of backend commit `203c502`, the last that has it); the comments here say only where the port has
//! to take care to match it. Two places need care beyond following the code:
//!
//! - Python's `sum()` of floats is compensated (Neumaier's, since 3.12), so every `sum()` there is
//!   `py_sum` here, and a plain `+=` loop there is one here.
//! - `Lineups.change` adds up its days in the order Python iterates a set of day indices, which is
//!   the order of CPython's hash table, not ascending. `PySet` rebuilds that table.
//!
//! The backend sends every player's expected points on each day he plays (`Lineups.ev`) and the seats
//! he can fill; nothing here reads a schedule or a projection. Players are named by their index in
//! the request, and every answer names them the same way.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use fantasy::seat::best_seats;
use serde::{Deserialize, Serialize};

use crate::stream_plan::{PlanError, MAX_SEATS, MAX_VALUE};

/// More days than any window holds, more players than any league holds: the bounds on a request.
pub const MAX_DAYS: usize = 400;
pub const MAX_PLAYERS: usize = 5000;
/// ESPN leagues hold at most 20 teams of about 15; these caps keep a search's one-for-one and
/// two-for-one candidates (about teams x roster^3 at worst) to seconds of work under a permit.
pub const MAX_ROSTER: usize = 50;
pub const MAX_TEAMS: usize = 32;
pub const MAX_PICKUPS: usize = 10;
/// A player's worth over the rest of the season is at most this.
pub const MAX_WORTH: f64 = 1e9;

fn default_kept() -> usize {
    20
}

fn default_valued() -> usize {
    400
}

fn default_per_player() -> usize {
    2
}

fn default_pickups() -> usize {
    3
}

/// One player (one of Python's `ProjPlayer` objects): on a roster or among the free agents.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TradePlayer {
    /// Python's `_key`: his ESPN id, or a negative stand-in for a player without one.
    pub key: i64,
    #[serde(default)]
    pub espn_id: Option<i64>,
    pub name: String,
    /// His points per game.
    pub value: f64,
    /// His points over the rest of the season (`worth`, by ESPN id; 0 without one).
    pub worth: f64,
    #[serde(default)]
    pub ir: bool,
    /// The lineup seats he can fill (`seat_indices`), in Python's order.
    pub seats: Vec<usize>,
    /// His expected points in them on each window day he plays (`Lineups.ev`): (day index, points), days
    /// ascending, points above 0. Players with the same key send the same lineups.
    pub ev: Vec<(usize, f64)>,
    /// The other seats of one who hits and pitches, and his points in those: he fills either, never both.
    /// None for everybody else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<Seated>,
}

/// Each window day a player scores on in either kind of seat (`TradePlayer`'s `ev` and `other`), at the most
/// he is worth on it.
pub fn best_days(ev: &[(usize, f64)], other: Option<&Seated>) -> Vec<(usize, f64)> {
    let Some(other) = other else { return ev.to_vec() };
    let mut days: BTreeMap<usize, f64> = ev.iter().copied().collect();
    for &(i, x) in &other.ev {
        let best = days.entry(i).or_insert(x);
        *best = best.max(x);
    }
    days.into_iter().collect()
}

/// The lineup seats a player can fill, and his expected points in them by window day, as `TradePlayer`'s.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Seated {
    pub seats: Vec<usize>,
    pub ev: Vec<(usize, f64)>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TradeRoster {
    pub league_team_id: i64,
    /// Indices into the request's players, in the roster's order.
    pub players: Vec<usize>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TradeRequest {
    /// The window's days that have games (`Lineups.days`) and the lineup's seats.
    pub days: usize,
    pub seats: usize,
    pub players: Vec<TradePlayer>,
    /// Every roster, in the league's order.
    pub rosters: Vec<TradeRoster>,
    /// The free agents as Python read them (indices into the players). Those without an ESPN id are
    /// left out, as Python leaves them out of its pool.
    pub free_agents: Vec<usize>,
    pub mine: i64,
    #[serde(default)]
    pub partner: Option<i64>,
    /// Your players by ESPN id, never offered or dropped.
    #[serde(default)]
    pub protected: Vec<i64>,
    /// The players a roster holds outside IR.
    pub limit: i64,
    /// The least a side must gain over the window; none when the window has no days (Python's inf).
    pub min_total: Option<f64>,
    #[serde(default = "default_kept")]
    pub kept: usize,
    #[serde(default = "default_valued")]
    pub valued: usize,
    #[serde(default = "default_per_player")]
    pub per_player: usize,
    #[serde(default = "default_pickups")]
    pub pickups: usize,
    /// A partner's own free-agent moves hold to what any manager would do: a drop only for a free
    /// agent at least as good per game and better over the rest of the season, and never one of
    /// your adds.
    #[serde(default)]
    pub plain_partners: bool,
    /// With `plain_partners`, a drop only for a free agent better over the rest of the season,
    /// whatever either scores a game (backend#178's rule).
    #[serde(default)]
    pub plain_worth_only: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct FoundTrade {
    pub partner: i64,
    pub give: Vec<usize>,
    pub get: Vec<usize>,
    pub add: Vec<usize>,
    pub drop: Vec<usize>,
    pub partner_adds: Vec<usize>,
    pub partner_drops: Vec<usize>,
    /// What each side's lineups gain over the window.
    pub you: f64,
    pub them: f64,
}

/// A free-agent move a side makes on its own before any trade.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Pickup {
    pub league_team_id: i64,
    pub add: usize,
    pub drop: Option<usize>,
    pub gain: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct TradeResult {
    pub trades: Vec<FoundTrade>,
    pub free_agent_moves: Vec<Pickup>,
    pub partner_free_agent_moves: Vec<Pickup>,
    pub tried: usize,
    pub valued: usize,
    pub both_gain: usize,
    pub complete: bool,
    pub lineups_valued: usize,
}

pub fn check(req: &TradeRequest) -> Result<(), PlanError> {
    let err = |m: &str| Err(PlanError(m.into()));
    if req.days > MAX_DAYS {
        return Err(PlanError(format!("a window can have at most {MAX_DAYS} days")));
    }
    // Python adds up a day's points when the league has no starting slots; no league has none
    if req.seats == 0 || req.seats > MAX_SEATS as usize {
        return Err(PlanError(format!("a lineup needs 1 to {MAX_SEATS} seats")));
    }
    if req.players.len() > MAX_PLAYERS {
        return Err(PlanError(format!("a request can have at most {MAX_PLAYERS} players")));
    }
    for p in &req.players {
        let other = p.other.iter().map(|o| (&o.seats, &o.ev));
        for (seats, ev) in std::iter::once((&p.seats, &p.ev)).chain(other) {
            if seats.iter().any(|&j| j >= req.seats) {
                return err("a player's seats must be the lineup's");
            }
            if ev.iter().any(|&(i, _)| i >= req.days) || ev.windows(2).any(|w| w[1].0 <= w[0].0) {
                return err("a player's days must be the window's, ascending");
            }
        }
        let ev = || p.ev.iter().chain(p.other.iter().flat_map(|o| &o.ev));
        let points = |x: f64| x.is_finite() && x.abs() <= MAX_VALUE;
        if ev().any(|&(_, x)| !points(x) || x <= 0.0) || !points(p.value) {
            return err("every value must be a number of points");
        }
        // a day's points are a game's times the chance he plays it, so the search may bound a
        // free agent's fill by his points a game on each of his days
        if ev().any(|&(_, x)| x > p.value) {
            return err("a player's points on a day can't be more than his points a game");
        }
        if !p.worth.is_finite() || p.worth.abs() > MAX_WORTH {
            return err("every worth must be a number of points");
        }
        match p.espn_id {
            Some(id) if id != p.key => return err("a player with an ESPN id is keyed by it"),
            None if p.key >= 0 => return err("a player without an ESPN id has a negative key"),
            _ => {}
        }
    }
    let mut lineups: HashMap<i64, usize> = HashMap::new();
    for (n, p) in req.players.iter().enumerate() {
        let first = &req.players[*lineups.entry(p.key).or_insert(n)];
        if first.seats != p.seats || first.ev != p.ev || first.other != p.other {
            return err("players with the same key must have the same lineups");
        }
    }
    let mut seen = HashSet::new();
    for &n in req.rosters.iter().flat_map(|r| &r.players).chain(&req.free_agents) {
        if n >= req.players.len() {
            return err("a roster or the free agents name a player the request doesn't have");
        }
        if !seen.insert(n) {
            return err("a player can be on one roster or among the free agents, once");
        }
    }
    if req.rosters.iter().map(|r| r.league_team_id).collect::<HashSet<_>>().len() != req.rosters.len() {
        return err("a team can be listed only once");
    }
    if req.rosters.len() > MAX_TEAMS || req.rosters.iter().any(|r| r.players.len() > MAX_ROSTER) {
        return Err(PlanError(format!("a league can have at most {MAX_TEAMS} teams of {MAX_ROSTER} players")));
    }
    // one player on one team: the search keys a swap by its players' ESPN ids, across partners
    let mut rostered = HashSet::new();
    if !req.rosters.iter().flat_map(|r| &r.players).all(|&n| rostered.insert(req.players[n].key)) {
        return err("a player can be on one team's roster only");
    }
    if !req.rosters.iter().any(|r| r.league_team_id == req.mine) {
        return err("your team must be one of the league's");
    }
    if let Some(p) = req.partner {
        if p == req.mine || !req.rosters.iter().any(|r| r.league_team_id == p) {
            return err("That team isn't another team in your league");
        }
    }
    if !(0..=MAX_ROSTER as i64).contains(&req.limit) {
        return Err(PlanError(format!("limit must be 0 to {MAX_ROSTER} players")));
    }
    if let Some(m) = req.min_total {
        if !(m > 0.0 && m.is_finite()) {
            return err("min_total must be a positive number");
        }
    }
    if req.kept == 0 || req.per_player == 0 {
        return err("kept and per_player must be at least 1");
    }
    if req.pickups > MAX_PICKUPS {
        return Err(PlanError(format!("pickups can be at most {MAX_PICKUPS}")));
    }
    Ok(())
}

// ------------------------------- Python's arithmetic ------------------------------- //

/// Python's `sum()` of floats (CPython 3.12 on): Neumaier's compensated sum, its compensation added
/// at the end when it is finite and not zero. An empty sum is Python's int 0, which adds as 0.0.
pub(crate) fn py_sum(xs: impl IntoIterator<Item = f64>) -> f64 {
    let (mut f, mut c) = (0.0f64, 0.0f64);
    for x in xs {
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    f
}

/// Python's `min(a, b)`: `a` unless `b` is less.
fn py_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// Python's `max(a, b)`: `a` unless `b` is more.
fn py_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// The order Python iterates a set of small non-negative ints built by `set.update(dict)` calls:
/// CPython's open-addressed table (`Objects/setobject.c`, the same in 3.12 and 3.13), where an int
/// hashes to itself. Checked against both interpreters on random day sets.
struct PySet {
    table: Vec<usize>,
    mask: usize,
    fill: usize,
}

const EMPTY: usize = usize::MAX;
const LINEAR_PROBES: usize = 9;
const PERTURB_SHIFT: u32 = 5;

impl PySet {
    fn new() -> Self {
        PySet { table: vec![EMPTY; 8], mask: 7, fill: 0 }
    }

    /// `set.update(d)` for a dict `d` with these keys, in its order: one resize up front when the
    /// dict could fill the table, then each key added.
    fn update(&mut self, keys: impl ExactSizeIterator<Item = usize>) {
        let n = keys.len();
        if (self.fill + n) * 5 >= self.mask * 3 {
            self.resize((self.fill + n) * 2);
        }
        for k in keys {
            self.add(k);
        }
    }

    fn add(&mut self, key: usize) {
        let mask = self.mask;
        let mut i = key & mask;
        let mut perturb = key;
        loop {
            let probes = if i + LINEAR_PROBES <= mask { LINEAR_PROBES } else { 0 };
            for e in i..=i + probes {
                if self.table[e] == EMPTY {
                    self.table[e] = key;
                    self.fill += 1;
                    if self.fill * 5 >= mask * 3 {
                        let used = self.fill;
                        self.resize(if used > 50000 { used * 2 } else { used * 4 });
                    }
                    return;
                }
                if self.table[e] == key {
                    return;
                }
            }
            perturb >>= PERTURB_SHIFT;
            i = (i * 5 + 1 + perturb) & mask;
        }
    }

    /// The smallest table larger than `minused`, filled again in the old table's order. Nothing is
    /// ever removed, so the table holds no dummies and `fill` is `used`.
    fn resize(&mut self, minused: usize) {
        let mut size = 8;
        while size <= minused {
            size <<= 1;
        }
        let old = std::mem::replace(&mut self.table, vec![EMPTY; size]);
        self.mask = size - 1;
        for key in old.into_iter().filter(|&k| k != EMPTY) {
            self.insert_clean(key);
        }
    }

    fn insert_clean(&mut self, key: usize) {
        let mask = self.mask;
        let mut i = key & mask;
        let mut perturb = key;
        loop {
            if self.table[i] == EMPTY {
                self.table[i] = key;
                return;
            }
            if i + LINEAR_PROBES <= mask {
                for j in 1..=LINEAR_PROBES {
                    if self.table[i + j] == EMPTY {
                        self.table[i + j] = key;
                        return;
                    }
                }
            }
            perturb >>= PERTURB_SHIFT;
            i = (i * 5 + 1 + perturb) & mask;
        }
    }

    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.table.iter().copied().filter(|&k| k != EMPTY)
    }
}

/// FxHash (rustc's): the memo's keys are short runs of small ints, which SipHash is slow on.
#[derive(Default, Clone, Copy)]
struct Fx(u64);

impl Fx {
    fn add(&mut self, w: u64) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut b = [0u8; 8];
            b[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(b));
        }
    }
    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
    fn write_i64(&mut self, i: i64) {
        self.add(i as u64);
    }
}

type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;
type FxSet<K> = HashSet<K, BuildHasherDefault<Fx>>;

// ------------------------------- lineups ------------------------------- //

/// A lineup player: one key, however many players share it.
type K = u32;
const NOBODY: K = K::MAX;

/// A day's players: sorted lineup players, standing for Python's frozenset.
type DaySet = Vec<K>;

/// A player's day in his other seats.
#[derive(Clone)]
struct Turn {
    k: K,
    /// What he is worth in his usual seats that day, 0 when he has nothing to do there.
    usual: f64,
    points: f64,
    seats: Vec<usize>,
}

/// Python's `Lineups`: each day's lineup, remembered by the set of players playing it.
struct Lineups {
    days: usize,
    seats: usize,
    key: Vec<i64>,
    /// Each player's days, at the most he is worth on them.
    ev: Vec<Vec<(usize, f64)>>,
    /// ev as a table, day by day: 0 on a day he doesn't play.
    evd: Vec<f64>,
    seat_of: Vec<Vec<usize>>,
    /// Day by day, who is worth something in other seats too (`TradePlayer::other`).
    turns: Vec<Vec<Turn>>,
    raw: Vec<f64>,
    /// [day, players...] -> its lineup in `store`
    memo: FxMap<Box<[u32]>, usize>,
    store: Vec<(f64, Box<[K]>)>,
    evaluated: usize,
    /// scratch, kept between calls
    buf: Vec<u32>,
    order: Vec<(f64, i64, K)>,
    seen: Vec<bool>,
    stack: Vec<usize>,
}

impl Lineups {
    fn ev_on(&self, k: K, i: usize) -> f64 {
        self.evd[k as usize * self.days + i]
    }

    /// `Lineups.seat`: day `i`'s lineup of `keys`, its value and who holds each seat, as an index into
    /// `store`. Who holds them isn't kept where `turns` has one of `keys`: `gain` doesn't ask.
    fn seat(&mut self, i: usize, keys: &[K]) -> usize {
        self.buf.clear();
        self.buf.push(i as u32);
        self.buf.extend_from_slice(keys);
        if let Some(&hit) = self.memo.get(&self.buf[..]) {
            return hit;
        }
        self.evaluated += 1;
        if self.turns_among(i, keys) {
            let total = self.day_of_two_kinds(i, keys);
            return self.keep(total, vec![]);
        }
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        order.extend(keys.iter().map(|&k| (self.ev_on(k, i), self.key[k as usize], k)));
        // best first, then by key: (-ev, key) in Python
        order.sort_unstable_by(|a, b| b.0.partial_cmp(&a.0).unwrap().then(a.1.cmp(&b.1)));
        let mut owner = vec![NOBODY; self.seats];
        let seen = &mut self.seen;
        let (mut total, mut filled) = (0.0f64, 0usize);
        for &(x, _, k) in &order {
            seen.clear();
            seen.resize(self.seats, false);
            if place(k, seen, &mut owner, &self.seat_of) {
                total += x;
                filled += 1;
                if filled == owner.len() {
                    break;
                }
            }
        }
        self.order = order;
        self.keep(total, owner)
    }

    /// The lineup of the day and players in `buf`, kept.
    fn keep(&mut self, total: f64, owner: Vec<K>) -> usize {
        let at = self.store.len();
        self.store.push((total, owner.into_boxed_slice()));
        self.memo.insert(self.buf.clone().into_boxed_slice(), at);
        at
    }

    /// Whether one of `keys` is worth something in two kinds of seat on day `i`.
    fn turns_among(&self, i: usize, keys: &[K]) -> bool {
        self.turns[i].iter().any(|t| keys.contains(&t.k))
    }

    /// Day `i`'s best lineup of `keys` where some are worth something in two kinds of seat.
    fn day_of_two_kinds(&self, i: usize, keys: &[K]) -> f64 {
        let adds = |&k: &K| {
            let turn = self.turns[i].iter().find(|t| t.k == k);
            let mut row = vec![0.0; self.seats];
            for &j in &self.seat_of[k as usize] {
                row[j] = turn.map_or_else(|| self.ev_on(k, i), |t| t.usual);
            }
            for (&j, points) in turn.iter().flat_map(|t| t.seats.iter().map(|j| (j, t.points))) {
                row[j] = points;
            }
            row
        };
        py_sum(best_seats(&keys.iter().map(adds).collect::<Vec<_>>()))
    }

    fn day(&mut self, i: usize, keys: &[K]) -> f64 {
        let at = self.seat(i, keys);
        self.store[at].0
    }

    /// `Lineups.gain`: what `k` adds to day `i`'s lineup of `keys`, read off that lineup.
    fn gain(&mut self, i: usize, keys: &[K], k: K) -> f64 {
        if self.turns_among(i, &[k]) || self.turns_among(i, keys) {
            // he, or one he plays with, may change seats: no path through that lineup says what he adds
            let mut with = keys.to_vec();
            with.push(k);
            with.sort_unstable();
            with.dedup();
            return self.day(i, &with) - self.day(i, keys);
        }
        let x = self.ev_on(k, i);
        let at = self.seat(i, keys);
        let Lineups { store, seat_of, evd, days, seen, stack, seats, .. } = self;
        let owner = &store[at].1;
        seen.clear();
        seen.resize(*seats, false);
        stack.clear();
        stack.extend_from_slice(&seat_of[k as usize]);
        let mut low = x;
        while let Some(j) = stack.pop() {
            if seen[j] {
                continue;
            }
            seen[j] = true;
            let h = owner[j];
            if h == NOBODY {
                return x;
            }
            low = py_min(low, evd[h as usize * *days + i]);
            stack.extend_from_slice(&seat_of[h as usize]);
        }
        x - low
    }

    /// `Lineups.by_day`: each day's players.
    fn by_day(&self, keys: impl IntoIterator<Item = K>) -> Vec<DaySet> {
        let mut out: Vec<DaySet> = vec![Vec::new(); self.days];
        for k in keys {
            for &(i, _) in &self.ev[k as usize] {
                out[i].push(k);
            }
        }
        for s in &mut out {
            s.sort_unstable();
            s.dedup();
        }
        out
    }

    /// `Lineups.change`: what swapping `out` for `into` changes a roster's lineups by.
    fn change(&mut self, base: &[DaySet], out: &[K], into: &[K]) -> f64 {
        let mut touched = PySet::new();
        for &k in out.iter().chain(into) {
            touched.update(self.ev[k as usize].iter().map(|&(i, _)| i));
        }
        let days: Vec<usize> = touched.iter().collect();
        let mut delta = 0.0f64;
        let mut now: DaySet = Vec::new();
        for i in days {
            let was = &base[i];
            now.clear();
            now.extend(was.iter().copied().filter(|k| !out.contains(k)));
            now.extend(into.iter().copied().filter(|&k| self.ev_on(k, i) > 0.0));
            now.sort_unstable();
            now.dedup();
            if now != *was {
                let after = self.day(i, &now);
                let before = self.day(i, was);
                delta += after - before;
            }
        }
        delta
    }

    /// `Lineups.swap`: `change(base, [out], [into])` one day's lineup at a time.
    fn swap(&mut self, base: &[DaySet], loss: f64, out: K, into: K) -> f64 {
        let mut delta = -loss;
        let mut without: DaySet = Vec::new();
        for n in 0..self.ev[into as usize].len() {
            let i = self.ev[into as usize][n].0;
            without.clear();
            without.extend(base[i].iter().copied().filter(|&k| k != out));
            delta += self.gain(i, &without, into);
        }
        delta
    }
}

/// The augmenting path of `Lineups.seat`: seat `k`, moving holders along a chain when that frees a
/// seat for him.
fn place(k: K, seen: &mut [bool], owner: &mut [K], seat_of: &[Vec<usize>]) -> bool {
    for &j in &seat_of[k as usize] {
        if !seen[j] {
            seen[j] = true;
            let h = owner[j];
            if h == NOBODY || place(h, seen, owner, seat_of) {
                owner[j] = k;
                return true;
            }
        }
    }
    false
}

// ------------------------------- the search ------------------------------- //

/// The free-agent moves a side makes on its own: (add, drop, gain).
type Moves = Vec<(usize, Option<usize>, f64)>;

/// A player on a roster: one of the request's players, on IR or not (a pickup goes to the bench).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Held {
    n: usize,
    ir: bool,
}

/// `_Side`: one roster in the search.
struct Side {
    tid: i64,
    roster: Vec<Held>,
    base: Vec<DaySet>,
    loss: FxMap<K, f64>,
    before: i64,
}

struct Trade {
    partner: usize,
    give: Vec<usize>,
    get: Vec<usize>,
    /// the ESPN ids given and got: the last of `_chosen`'s sort keys
    give_ids: Vec<Option<i64>>,
    get_ids: Vec<Option<i64>>,
    bound: f64,
    estimate: f64,
    add: Vec<usize>,
    drop: Vec<usize>,
    partner_adds: Vec<usize>,
    partner_drops: Vec<usize>,
    you: f64,
    them: f64,
}

impl Trade {
    fn new(req: &TradeRequest, partner: usize, give: Vec<usize>, get: Vec<usize>) -> Self {
        let ids = |ns: &[usize]| ns.iter().map(|&n| req.players[n].espn_id).collect();
        Trade {
            partner,
            give_ids: ids(&give),
            get_ids: ids(&get),
            give,
            get,
            bound: f64::INFINITY,
            estimate: f64::INFINITY,
            add: vec![],
            drop: vec![],
            partner_adds: vec![],
            partner_drops: vec![],
            you: f64::NEG_INFINITY,
            them: f64::NEG_INFINITY,
        }
    }

    fn score(&self) -> f64 {
        py_min(self.you, 2.0 * self.them)
    }
}

/// Python's sort key `(-a, ...)` on floats: the larger first.
fn desc(a: f64, b: f64) -> std::cmp::Ordering {
    b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal)
}

struct Search<'a> {
    req: &'a TradeRequest,
    lu: Lineups,
    /// Each player's lineup key.
    k: Vec<K>,
    min_total: f64,
    pool: Vec<usize>,
    by_raw: Vec<usize>,
}

impl<'a> Search<'a> {
    fn new(req: &'a TradeRequest) -> Self {
        let mut index: FxMap<i64, K> = FxMap::default();
        let mut k = Vec::with_capacity(req.players.len());
        let (mut key, mut ev, mut seat_of) = (vec![], vec![], vec![]);
        let mut turns: Vec<Vec<Turn>> = vec![Vec::new(); req.days];
        for p in &req.players {
            let next = index.len() as K;
            let at = *index.entry(p.key).or_insert(next);
            if at == next {
                key.push(p.key);
                ev.push(best_days(&p.ev, p.other.as_ref()));
                seat_of.push(p.seats.clone());
                for (i, points) in p.other.iter().flat_map(|o| o.ev.iter().copied()) {
                    let usual = p.ev.iter().find(|d| d.0 == i).map_or(0.0, |d| d.1);
                    let seats = p.other.as_ref().map_or(vec![], |o| o.seats.clone());
                    turns[i].push(Turn { k: at, usual, points, seats });
                }
            }
            k.push(at);
        }
        let mut evd = vec![0.0; key.len() * req.days];
        for (n, days) in ev.iter().enumerate() {
            for &(i, x) in days {
                evd[n * req.days + i] = x;
            }
        }
        // `raw`: the dict's values in insertion order, days ascending
        let raw = ev.iter().map(|days: &Vec<(usize, f64)>| py_sum(days.iter().map(|&(_, x)| x))).collect();
        let lu = Lineups {
            days: req.days,
            seats: req.seats,
            key,
            ev,
            evd,
            seat_of,
            turns,
            raw,
            memo: FxMap::default(),
            store: vec![],
            evaluated: 0,
            buf: vec![],
            order: vec![],
            seen: vec![],
            stack: vec![],
        };
        let p = &req.players;
        let mut pool: Vec<usize> = req.free_agents.iter().copied().filter(|&n| p[n].espn_id.is_some()).collect();
        pool.sort_by(|&a, &b| desc(p[a].worth, p[b].worth).then_with(|| p[a].name.cmp(&p[b].name)));
        let mut by_raw = pool.clone();
        by_raw.sort_by(|&a, &b| {
            desc(lu.raw[k[a] as usize], lu.raw[k[b] as usize]).then_with(|| p[a].name.cmp(&p[b].name))
        });
        Search { req, lu, k, min_total: req.min_total.unwrap_or(f64::INFINITY), pool, by_raw }
    }

    fn espn(&self, n: usize) -> Option<i64> {
        self.req.players[n].espn_id
    }

    fn worth(&self, n: usize) -> f64 {
        self.req.players[n].worth
    }

    fn name(&self, n: usize) -> &str {
        &self.req.players[n].name
    }

    fn held(&self, n: usize) -> Held {
        Held { n, ir: self.req.players[n].ir }
    }

    fn roster(&self, tid: i64) -> Vec<Held> {
        let r = self.req.rosters.iter().find(|r| r.league_team_id == tid).expect("checked");
        r.players.iter().map(|&n| self.held(n)).collect()
    }

    fn keys(&self, players: impl IntoIterator<Item = usize>) -> Vec<K> {
        players.into_iter().map(|n| self.k[n]).collect()
    }

    /// The first of `players` a roster cuts first: Python's `min(...)` keyed by least worth over the
    /// rest of the season, then name.
    fn least(&self, players: impl IntoIterator<Item = Held>) -> Option<Held> {
        let p = &self.req.players;
        let mut low: Option<Held> = None;
        for h in players {
            let less = match low {
                None => true,
                Some(l) => {
                    let (a, b) = (&p[h.n], &p[l.n]);
                    // a tuple compares at its first unequal place
                    if a.worth != b.worth {
                        a.worth < b.worth
                    } else {
                        a.name < b.name
                    }
                }
            };
            if less {
                low = Some(h);
            }
        }
        low
    }

    fn in_set(&self, n: usize, set: &FxSet<i64>) -> bool {
        self.espn(n).is_some_and(|e| set.contains(&e))
    }

    /// `pickups`: the roster after the free-agent moves it gains from alone.
    fn pickups(&mut self, roster: Vec<Held>, keep: &FxSet<i64>, skip: &FxSet<i64>, plain: bool) -> (Vec<Held>, Moves) {
        let mut players = roster;
        let mut moves = vec![];
        let mut used: FxSet<i64> = FxSet::default();
        let min_total = self.min_total;
        for _ in 0..self.req.pickups {
            let base = self.lu.by_day(self.keys(players.iter().map(|h| h.n)));
            let mut drops: Vec<usize> = players
                .iter()
                .filter(|h| !h.ir && self.espn(h.n).is_some() && !self.in_set(h.n, keep) && !self.in_set(h.n, &used))
                .map(|h| h.n)
                .collect();
            let mut loss: FxMap<K, f64> = FxMap::default();
            for &d in &drops {
                let kd = self.k[d];
                let l = -self.lu.change(&base, &[kd], &[]);
                loss.insert(kd, l);
            }
            drops.sort_by(|&a, &b| {
                loss[&self.k[a]].partial_cmp(&loss[&self.k[b]]).unwrap().then_with(|| self.name(a).cmp(self.name(b)))
            });
            let room = (players.iter().filter(|h| !h.ir).count() as i64) < self.req.limit;
            let (mut best, mut pick): (f64, Option<(usize, Option<usize>)>) = (min_total, None);
            // at least min_total to be taken at all, then strictly more than the best so far
            let beats = |g: f64, best: f64, picked: bool| if picked { g > best } else { g >= min_total };
            for fi in 0..self.by_raw.len() {
                let f = self.by_raw[fi];
                let kf = self.k[f];
                if !beats(self.lu.raw[kf as usize], best, pick.is_some()) {
                    break;
                }
                if self.in_set(f, &used) || self.in_set(f, skip) {
                    continue;
                }
                let days: Vec<usize> = self.lu.ev[kf as usize].iter().map(|&(i, _)| i).collect();
                let gains: Vec<f64> = days.iter().map(|&i| self.lu.gain(i, &base[i], kf)).collect();
                let alone = py_sum(gains);
                if !beats(alone, best, pick.is_some()) {
                    continue;
                }
                if room {
                    (best, pick) = (alone, Some((f, None)));
                    continue;
                }
                for &d in &drops {
                    let kd = self.k[d];
                    if plain {
                        let (pd, pf) = (&self.req.players[d], &self.req.players[f]);
                        if pd.worth >= pf.worth || (!self.req.plain_worth_only && pd.value > pf.value) {
                            continue;
                        }
                    }
                    let freed = py_sum(days.iter().map(|&i| self.lu.ev_on(kd, i)));
                    if !beats(alone - loss[&kd] + freed, best, pick.is_some()) {
                        continue;
                    }
                    let gained = self.lu.swap(&base, loss[&kd], kd, kf);
                    if beats(gained, best, pick.is_some()) {
                        (best, pick) = (gained, Some((f, Some(d))));
                        if gained >= alone {
                            break;
                        }
                    }
                }
            }
            let Some((f, d)) = pick else { break };
            players.retain(|h| Some(h.n) != d);
            players.push(Held { n: f, ir: false });
            used.insert(self.espn(f).expect("the pool has ESPN ids"));
            moves.push((f, d, best));
        }
        (players, moves)
    }

    fn side(&mut self, tid: i64, roster: Vec<Held>) -> Side {
        let keys = self.keys(roster.iter().map(|h| h.n));
        let base = self.lu.by_day(keys.iter().copied());
        let mut loss: FxMap<K, f64> = FxMap::default();
        for &k in &keys {
            if let std::collections::hash_map::Entry::Vacant(e) = loss.entry(k) {
                e.insert(-self.lu.change(&base, &[k], &[]));
            }
        }
        let before = roster.iter().filter(|h| !h.ir).count() as i64;
        Side { tid, roster, base, loss, before }
    }

    /// `_fit`: a roster after a trade fitted to its spots. Returns the roster, its drops and its adds.
    fn fit_roster(
        &self,
        mut players: Vec<Held>,
        before: i64,
        received: &FxSet<i64>,
        keep: &FxSet<i64>,
        taken: &mut FxSet<i64>,
    ) -> (Vec<Held>, Vec<usize>, Vec<usize>) {
        let limit = self.req.limit;
        let active = |ps: &[Held]| ps.iter().filter(|h| !h.ir).count() as i64;
        let (mut drops, mut adds) = (vec![], vec![]);
        let room = limit.max(before);
        while active(&players) > room {
            let cands =
                players.iter().copied().filter(|h| !h.ir && !self.in_set(h.n, received) && !self.in_set(h.n, keep));
            let Some(low) = self.least(cands) else { break };
            players.retain(|h| h.n != low.n);
            drops.push(low.n);
        }
        let want = limit.min(before);
        for &f in &self.pool {
            if active(&players) >= want {
                break;
            }
            let e = self.espn(f).expect("the pool has ESPN ids");
            if taken.contains(&e) {
                continue;
            }
            taken.insert(e);
            players.push(Held { n: f, ir: false });
            adds.push(f);
        }
        (players, drops, adds)
    }
}

/// `_chosen`'s order: best score first, then what you gain, the partner and the players.
fn rank(trades: &[Trade], sides: &[Side], a: usize, b: usize) -> std::cmp::Ordering {
    let (x, y) = (&trades[a], &trades[b]);
    desc(x.score(), y.score())
        .then_with(|| desc(x.you, y.you))
        .then_with(|| sides[x.partner].tid.cmp(&sides[y.partner].tid))
        .then_with(|| x.give_ids.cmp(&y.give_ids))
        .then_with(|| x.get_ids.cmp(&y.get_ids))
}

/// `_chosen`: the trades kept, best score first, at most `per_player` bringing you the same player.
/// `ranked` is the found trades in `_chosen`'s order (Python sorts them again each time; a trade
/// found later goes after those it ties, as a stable sort puts it).
fn chosen(req: &TradeRequest, trades: &[Trade], ranked: &[usize], kept: usize) -> Vec<usize> {
    let mut out = vec![];
    let mut per: FxMap<Option<i64>, usize> = FxMap::default();
    for &c in ranked {
        let got = &trades[c].get_ids;
        if got.iter().any(|g| per.get(g).copied().unwrap_or(0) >= req.per_player) {
            continue;
        }
        out.push(c);
        for &g in got {
            *per.entry(g).or_insert(0) += 1;
        }
        if out.len() == kept {
            break;
        }
    }
    out
}

/// `find_trades`'s search, from the inputs the backend worked out.
pub fn find_trades(req: &TradeRequest) -> Result<TradeResult, PlanError> {
    check(req)?;
    let mut s = Search::new(req);
    let min_total = s.min_total;
    let limit = req.limit;
    let empty: FxSet<i64> = FxSet::default();

    // every side as it stands after its own free-agent moves
    let protected: FxSet<i64> = req.protected.iter().copied().collect();
    let (mine_after, my_moves) = s.pickups(s.roster(req.mine), &protected, &empty, false);
    let me = s.side(req.mine, mine_after);
    let my_adds: FxSet<i64> = my_moves.iter().map(|&(f, _, _)| s.espn(f).unwrap()).collect();
    let keep_mine: FxSet<i64> = protected.union(&my_adds).copied().collect();
    let skip = if req.plain_partners { my_adds.clone() } else { FxSet::default() };
    let mut others: Vec<Side> = vec![];
    let mut their_moves: Vec<Moves> = vec![];
    for r in &req.rosters {
        if r.league_team_id != req.mine && req.partner.is_none_or(|p| p == r.league_team_id) {
            let (after, moves) = s.pickups(s.roster(r.league_team_id), &empty, &skip, req.plain_partners);
            others.push(s.side(r.league_team_id, after));
            their_moves.push(moves);
        }
    }
    let picked: Vec<FxSet<i64>> =
        their_moves.iter().map(|mv| mv.iter().map(|&(f, _, _)| s.espn(f).unwrap()).collect()).collect();
    let offered: Vec<Held> =
        me.roster.iter().copied().filter(|h| s.espn(h.n).is_some() && !s.in_set(h.n, &keep_mine)).collect();
    let theirs_of = |s: &Search, t: usize| -> Vec<Held> {
        others[t].roster.iter().copied().filter(|h| s.espn(h.n).is_some() && !s.in_set(h.n, &picked[t])).collect()
    };
    let w = |s: &Search, h: Held| s.worth(h.n);
    let e = |s: &Search, h: Held| s.espn(h.n).unwrap();

    let mut trades: Vec<Trade> = vec![];
    let mut found: Vec<usize> = vec![];
    let mut cands: Vec<usize> = vec![];
    let mut tried = 0usize;
    // one for one, every pair valued: a swap each way
    let mut swap_you: FxMap<(i64, i64), f64> = FxMap::default();
    let mut swap_them: FxMap<(i64, i64), f64> = FxMap::default();
    for (t, side) in others.iter().enumerate() {
        let theirs = theirs_of(&s, t);
        for &g in &offered {
            for &q in &theirs {
                tried += 1;
                let (kg, kq) = (s.k[g.n], s.k[q.n]);
                let you = s.lu.swap(&me.base, me.loss[&kg], kg, kq);
                let them = s.lu.swap(&side.base, side.loss[&kq], kq, kg);
                swap_you.insert((e(&s, g), e(&s, q)), you);
                swap_them.insert((e(&s, q), e(&s, g)), them);
                let mut c = Trade::new(req, t, vec![g.n], vec![q.n]);
                if g.ir || q.ir {
                    c.bound = py_min(you, 2.0 * them);
                    c.estimate = c.bound;
                    if you >= min_total && them >= min_total {
                        cands.push(trades.len());
                        trades.push(c);
                    }
                    continue;
                }
                (c.you, c.them) = (you, them);
                if you >= min_total && them >= min_total {
                    found.push(trades.len());
                    trades.push(c);
                }
            }
        }
    }

    // two for one only to consolidate, bounded by the swaps; the free agent a side that gives two
    // picks up first in a trade with each partner: the best one neither side took on its own
    let fill_by: Vec<Option<usize>> = (0..others.len())
        .map(|t| s.pool.iter().copied().find(|&f| !s.in_set(f, &my_adds) && !s.in_set(f, &picked[t])))
        .collect();
    let mut fills: FxMap<(i64, K, K, K), f64> = FxMap::default();
    let mut fill_gain = |s: &mut Search, side: &Side, fill: Option<usize>, out: (K, K)| -> f64 {
        let Some(fill) = fill else { return 0.0 };
        let fk = s.k[fill];
        let (a, b) = if out.0 <= out.1 { out } else { (out.1, out.0) };
        if let Some(&g) = fills.get(&(side.tid, fk, a, b)) {
            return g;
        }
        let days: Vec<usize> = s.lu.ev[fk as usize].iter().map(|&(i, _)| i).collect();
        let mut gains = Vec::with_capacity(days.len());
        let mut without: DaySet = Vec::new();
        for i in days {
            without.clear();
            without.extend(side.base[i].iter().copied().filter(|&k| k != a && k != b));
            gains.push(s.lu.gain(i, &without, fk));
        }
        let g = py_sum(gains);
        fills.insert((side.tid, fk, a, b), g);
        g
    };
    let fill_most = |s: &Search, fill: Option<usize>| -> f64 {
        fill.map_or(0.0, |f| s.req.players[f].value * s.lu.ev[s.k[f] as usize].len() as f64)
    };
    // the player a side drops when one more comes in for `out` than leaves, and what that costs:
    // nothing when nobody is left to drop (the full valuation finds whether the trade fits at all)
    let drop_loss = |s: &Search, side: &Side, out: Held, keep: &FxSet<i64>| -> f64 {
        let left = side.roster.iter().copied().filter(|h| h.n != out.n && !h.ir && !s.in_set(h.n, keep));
        s.least(left).map_or(0.0, |p| side.loss.get(&s.k[p.n]).copied().unwrap_or(0.0))
    };

    for t in 0..others.len() {
        let (theirs, fill) = (theirs_of(&s, t), fill_by[t]);
        let side = &others[t];
        for &q in &theirs {
            let kq = e(&s, q);
            for a in 0..offered.len() {
                for b in a + 1..offered.len() {
                    let (g1, g2) = (offered[a], offered[b]);
                    if !(w(&s, g1) < w(&s, q) && w(&s, g2) < w(&s, q)) {
                        continue;
                    }
                    tried += 1;
                    let (k1, k2) = (e(&s, g1), e(&s, g2));
                    let ub_them = swap_them[&(kq, k1)] + swap_them[&(kq, k2)] + side.loss[&s.k[q.n]];
                    if ub_them < min_total {
                        continue;
                    }
                    let mut ub_you = py_min(swap_you[&(k1, kq)], swap_you[&(k2, kq)]);
                    if ub_you + fill_most(&s, fill) < min_total {
                        continue;
                    }
                    let out = (s.k[g1.n], s.k[g2.n]);
                    let gained = fill_gain(&mut s, &me, fill, out);
                    ub_you += gained;
                    if ub_you >= min_total {
                        // as if the two went out apart, and the partner's drop cost him alone
                        let est_you = gained
                            + (swap_you[&(k1, kq)] - me.loss[&s.k[g2.n]] + swap_you[&(k2, kq)] - me.loss[&s.k[g1.n]])
                                / 2.0;
                        let est_them = ub_them - drop_loss(&s, side, q, &picked[t]);
                        let mut c = Trade::new(req, t, vec![g1.n, g2.n], vec![q.n]);
                        c.bound = py_min(ub_you, 2.0 * ub_them);
                        c.estimate = py_min(est_you, 2.0 * est_them);
                        cands.push(trades.len());
                        trades.push(c);
                    }
                }
            }
        }
        for &g in &offered {
            let kg = e(&s, g);
            for a in 0..theirs.len() {
                for b in a + 1..theirs.len() {
                    let (q1, q2) = (theirs[a], theirs[b]);
                    if !(w(&s, q1) < w(&s, g) && w(&s, q2) < w(&s, g)) {
                        continue;
                    }
                    tried += 1;
                    let (k1, k2) = (e(&s, q1), e(&s, q2));
                    let ub_you = swap_you[&(kg, k1)] + swap_you[&(kg, k2)] + me.loss[&s.k[g.n]];
                    if ub_you < min_total {
                        continue;
                    }
                    let mut ub_them = py_min(swap_them[&(k1, kg)], swap_them[&(k2, kg)]);
                    if ub_them + fill_most(&s, fill) < min_total {
                        continue;
                    }
                    let out = (s.k[q1.n], s.k[q2.n]);
                    let gained = fill_gain(&mut s, side, fill, out);
                    ub_them += gained;
                    if ub_them >= min_total {
                        let est_you = ub_you - drop_loss(&s, &me, g, &keep_mine);
                        let est_them = gained
                            + (swap_them[&(k1, kg)] - side.loss[&s.k[q2.n]] + swap_them[&(k2, kg)]
                                - side.loss[&s.k[q1.n]])
                                / 2.0;
                        let mut c = Trade::new(req, t, vec![g.n], vec![q1.n, q2.n]);
                        c.bound = py_min(ub_you, 2.0 * ub_them);
                        c.estimate = py_min(est_you, 2.0 * est_them);
                        cands.push(trades.len());
                        trades.push(c);
                    }
                }
            }
        }
    }

    // a trade's drops and pickups on both sides; false when you'd have to drop a protected player,
    // or either side has nobody left to drop
    let fit = |s: &Search, c: &mut Trade| -> bool {
        let t = &others[c.partner];
        let give_ids: FxSet<i64> = c.give.iter().filter_map(|&n| s.espn(n)).collect();
        let get_ids: FxSet<i64> = c.get.iter().filter_map(|&n| s.espn(n)).collect();
        let mut taken: FxSet<i64> = my_adds.union(&picked[c.partner]).copied().collect();
        let mut ours: Vec<Held> = me.roster.iter().copied().filter(|h| !s.in_set(h.n, &give_ids)).collect();
        ours.extend(c.get.iter().map(|&n| Held { n, ir: false }));
        let (ours, drop, add) = s.fit_roster(ours, me.before, &get_ids, &keep_mine, &mut taken);
        if ours.iter().filter(|h| !h.ir).count() as i64 > limit.max(me.before) {
            return false;
        }
        let mut theirs: Vec<Held> = t.roster.iter().copied().filter(|h| !s.in_set(h.n, &get_ids)).collect();
        theirs.extend(c.give.iter().map(|&n| Held { n, ir: false }));
        let (theirs, p_drops, p_adds) = s.fit_roster(theirs, t.before, &give_ids, &picked[c.partner], &mut taken);
        if theirs.iter().filter(|h| !h.ir).count() as i64 > limit.max(t.before) {
            return false;
        }
        (c.add, c.drop, c.partner_adds, c.partner_drops) = (add, drop, p_adds, p_drops);
        true
    };

    // the rest valued in full, the most promising first, until no bound left can make the list
    for &c in &found {
        fit(&s, &mut trades[c]);
    }
    cands.sort_by(|&a, &b| {
        desc(trades[a].estimate, trades[b].estimate).then_with(|| desc(trades[a].bound, trades[b].bound))
    });
    let mut ceiling = vec![f64::NEG_INFINITY; cands.len() + 1];
    for n in (0..cands.len()).rev() {
        ceiling[n] = py_max(trades[cands[n]].bound, ceiling[n + 1]);
    }
    let (mut done, mut complete) = (0usize, true);
    let mut ranked = found.clone();
    ranked.sort_by(|&a, &b| rank(&trades, &others, a, b));
    let mut top = chosen(req, &trades, &ranked, req.kept);
    for (n, &c) in cands.iter().enumerate() {
        if top.len() == req.kept && ceiling[n] < trades[*top.last().unwrap()].score() {
            break;
        }
        if done >= req.valued {
            complete = false;
            break;
        }
        if fit(&s, &mut trades[c]) {
            let tr = &trades[c];
            let t = &others[tr.partner];
            let you_out = s.keys(tr.give.iter().chain(&tr.drop).copied());
            let you_in = s.keys(tr.get.iter().chain(&tr.add).copied());
            let them_out = s.keys(tr.get.iter().chain(&tr.partner_drops).copied());
            let them_in = s.keys(tr.give.iter().chain(&tr.partner_adds).copied());
            let you = s.lu.change(&me.base, &you_out, &you_in);
            let them = s.lu.change(&t.base, &them_out, &them_in);
            (trades[c].you, trades[c].them) = (you, them);
        }
        done += 1;
        if trades[c].you >= min_total && trades[c].them >= min_total {
            found.push(c);
            let at = ranked.partition_point(|&x| rank(&trades, &others, x, c) != std::cmp::Ordering::Greater);
            ranked.insert(at, c);
            // chosen again at once: a trade bringing two players can push out two kept ones
            top = chosen(req, &trades, &ranked, req.kept);
        }
    }

    let row = |c: &Trade| FoundTrade {
        partner: others[c.partner].tid,
        give: c.give.clone(),
        get: c.get.clone(),
        add: c.add.clone(),
        drop: c.drop.clone(),
        partner_adds: c.partner_adds.clone(),
        partner_drops: c.partner_drops.clone(),
        you: c.you,
        them: c.them,
    };
    let pickup =
        |tid: i64, &(add, drop, gain): &(usize, Option<usize>, f64)| Pickup { league_team_id: tid, add, drop, gain };
    Ok(TradeResult {
        trades: top.iter().map(|&c| row(&trades[c])).collect(),
        free_agent_moves: my_moves.iter().map(|m| pickup(req.mine, m)).collect(),
        partner_free_agent_moves: others
            .iter()
            .zip(&their_moves)
            .flat_map(|(t, mv)| mv.iter().map(move |m| pickup(t.tid, m)))
            .collect(),
        tried,
        valued: swap_you.len() + done,
        both_gain: found.len(),
        complete,
        lineups_valued: s.lu.evaluated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_who_hits_and_pitches_is_seated_where_the_lineup_gains_more() {
        let player = |key: i64, usual: Seated, other: Option<Seated>| {
            let days = usual.ev.iter().chain(other.iter().flat_map(|o| &o.ev));
            let value = days.map(|&(_, x)| x).fold(0.0, f64::max);
            let (name, Seated { seats, ev }) = (format!("Player {key}"), usual);
            TradePlayer { key, espn_id: Some(key), name, value, worth: 1.0, ir: false, seats, ev, other }
        };
        // Seat 0 is a hitter's and seat 1 a pitcher's. The first hits every day and pitches on days 1 and 2.
        let bat = |points: f64| Seated { seats: vec![0], ev: (0..3).map(|i| (i, points)).collect() };
        let arm = |ev: &[(usize, f64)]| Seated { seats: vec![1], ev: ev.to_vec() };
        let players = vec![
            player(1, bat(4.0), Some(arm(&[(1, 15.0), (2, 15.0)]))),
            player(2, bat(3.0), None),
            player(3, arm(&[(0, 10.0), (1, 12.0), (2, 14.0)]), None),
        ];
        let roster = |id: i64, players: &[usize]| TradeRoster { league_team_id: id, players: players.to_vec() };
        let mut req = TradeRequest {
            days: 3,
            seats: 2,
            players,
            rosters: vec![roster(1, &[0, 1, 2]), roster(2, &[])],
            free_agents: vec![],
            mine: 1,
            partner: None,
            protected: vec![],
            limit: 3,
            min_total: Some(1.0),
            kept: 1,
            valued: 1,
            per_player: 1,
            pickups: 0,
            plain_partners: false,
            plain_worth_only: false,
        };
        assert!(check(&req).is_ok());
        let first = &req.players[0];
        assert_eq!(best_days(&first.ev, first.other.as_ref()), [(0, 4.0), (1, 15.0), (2, 15.0)]);
        let mut lineups = Search::new(&req).lu;
        let mut days = |keys: &[K]| [0, 1, 2].map(|i| lineups.day(i, keys));
        // with the bat beside him he pitches, unless the other arm is worth as much; without it he hits
        assert_eq!(days(&[0, 1, 2]), [14.0, 18.0, 18.0]);
        assert_eq!(days(&[0, 2]), [14.0, 16.0, 18.0]);
        assert_eq!(days(&[1, 2]), [13.0, 15.0, 17.0]);
        // what each adds to the other two is the difference
        let mut gains = |k: K, others: &[K]| [0, 1, 2].map(|i| lineups.gain(i, others, k));
        assert_eq!(gains(0, &[1, 2]), [1.0, 3.0, 1.0]);
        assert_eq!(gains(1, &[0, 2]), [0.0, 2.0, 0.0]);

        req.players[0].other = Some(arm(&[(3, 15.0)]));
        assert!(check(&req).is_err(), "a day past the window");
        req.players[0].other = Some(Seated { seats: vec![2], ev: vec![(1, 15.0)] });
        assert!(check(&req).is_err(), "a seat the lineup hasn't");
        req.players[0].other = Some(arm(&[(1, 16.0)]));
        assert!(check(&req).is_err(), "more than his value says");
    }
}
