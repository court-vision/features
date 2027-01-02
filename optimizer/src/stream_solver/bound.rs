//! The ceiling: prices on what the spots share, and each spot planned alone at those prices.
//!
//! Everything here is laid out by day, then by player still in play: `[day * n + i]`, with `i` his
//! place in `InPlay::ids`. Players who may fill the same slots sit together, so the inner loops run
//! over plain rows of floats.

use super::day::{slots_of, DayLineup};
use super::{Problem, Solver, MAX_SPOTS, MOST_ADDS, NOBODY, SLOTS};

/// Worth less than any plan: a choice that can't be made. Sums of a few of them stay hopeless.
pub(super) const NEVER: f64 = -1e18;
/// Below this a value has a `NEVER` in it.
const HOPELESS: f64 = -1e17;

/// A value for each number of adds it may use.
pub(super) type ByAdds = [f64; MOST_ADDS + 1];

/// The best of two spots together with up to each number of adds, shared out between them.
pub(super) fn together(a: &ByAdds, b: &ByAdds, most: usize) -> ByAdds {
    let mut out = [NEVER; MOST_ADDS + 1];
    for (i, x) in a[..=most].iter().enumerate() {
        for (y, best) in b[..=most - i].iter().zip(&mut out[i..=most]) {
            *best = best.max(x + y);
        }
    }
    out
}

/// `together` for one number of adds.
pub(super) fn together_with(a: &ByAdds, b: &ByAdds, adds: usize) -> f64 {
    a[..=adds].iter().zip(b[..=adds].iter().rev()).fold(NEVER, |best, (x, y)| best.max(x + y))
}

/// Nothing, whatever the adds.
pub(super) fn nothing(most: usize) -> ByAdds {
    let mut out = [NEVER; MOST_ADDS + 1];
    out[..=most].fill(0.0);
    out
}

/// The largest `a[i] + b[i]`. Four at a time, which the compiler turns into vector instructions.
fn largest_sum(a: &[f64], b: &[f64]) -> f64 {
    let ((fours_a, rest_a), (fours_b, rest_b)) = (a.as_chunks::<4>(), b.as_chunks::<4>());
    let mut best = [NEVER; 4];
    for (x, y) in fours_a.iter().zip(fours_b) {
        for i in 0..4 {
            let sum = x[i] + y[i];
            if sum > best[i] {
                best[i] = sum;
            }
        }
    }
    rest_a.iter().zip(rest_b).map(|(x, y)| x + y).chain(best).fold(NEVER, f64::max)
}

/// Players who may fill the same slots: `ids[start..end]`.
struct Group {
    /// Each day.
    slots: Vec<u16>,
    start: usize,
    end: usize,
}

/// The players some better plan could still use, and on which days.
pub(super) struct InPlay {
    pub n: usize,
    /// Each one's place in `Problem::players`, and back (`NOBODY` when he is out of play).
    pub ids: Vec<u16>,
    pub place: Vec<u16>,
    groups: Vec<Group>,
    group_of: Vec<usize>,
    /// What his units are worth if he starts.
    starts: Vec<f64>,
    /// 0 when he can hold a spot that day, `NEVER` when he can't; and the same for being added.
    pub hold: Vec<f64>,
    pub add: Vec<f64>,
    /// By place in `Problem::players`, the days struck out: no better plan has him in a spot then.
    struck: Vec<u64>,
}

impl InPlay {
    pub fn new(p: &Problem) -> Self {
        Self::without(p, vec![0; p.players.len()])
    }

    fn without(p: &Problem, struck: Vec<u64>) -> Self {
        let every_day = (1u64 << p.days) - 1;
        // a spot's player stays even when he is struck out of every day: he is who the spot drops
        let mut ids: Vec<u16> =
            (0..p.players.len()).filter(|&j| j < p.spots || struck[j] != every_day).map(|j| j as u16).collect();
        ids.sort_by(|&a, &b| (&p.players[a as usize].slots, a).cmp(&(&p.players[b as usize].slots, b)));
        let n = ids.len();
        let mut place = vec![NOBODY; p.players.len()];
        let mut groups: Vec<Group> = Vec::new();
        let mut group_of = Vec::with_capacity(n);
        for (i, &j) in ids.iter().enumerate() {
            place[j as usize] = i as u16;
            let slots = &p.players[j as usize].slots;
            match groups.last_mut() {
                Some(group) if group.slots == *slots => group.end = i + 1,
                _ => groups.push(Group { slots: slots.clone(), start: i, end: i + 1 }),
            }
            group_of.push(groups.len() - 1);
        }
        let mut starts = Vec::with_capacity(n * p.days);
        let mut hold = Vec::with_capacity(n * p.days);
        let mut add = Vec::with_capacity(n * p.days);
        let unless = |never: bool| if never { NEVER } else { 0.0 };
        for d in 0..p.days {
            for &j in &ids {
                let (j, player) = (j as usize, &p.players[j as usize]);
                let out = d < player.from || struck[j] >> d & 1 == 1;
                // a spot's player can't be back before he could have been dropped and waited
                let back_too_soon = j < p.spots && d < p.rehold;
                starts.push((player.units[d] * p.weight) as f64);
                hold.push(unless(out));
                add.push(unless(out || back_too_soon || player.no_add >> d & 1 == 1));
            }
        }
        InPlay { n, ids, place, groups, group_of, starts, hold, add, struck }
    }

    /// The place in play of a player in a spot, when he is in play and may hold it that day.
    pub fn holding(&self, day: usize, j: u16) -> Option<usize> {
        let i = self.place[j as usize];
        (i != NOBODY && self.hold[day * self.n + i as usize] == 0.0).then_some(i as usize)
    }
}

/// What a price is for.
enum Shared {
    /// A seat of one slot type.
    Seat,
    /// An add that day.
    Add,
    /// Holding a player of this limited position.
    Position(usize),
    /// Holding this player: only one spot can.
    Player(usize),
    /// Adding this player that day, `lag` days after a day he was held: he can't be back so soon.
    Return { lag: usize, i: usize },
}

/// The prices, all in one row: seats, adds, positions, then players and returns, which are the many.
/// A price is never below 0, but for a player who must keep his spot: that limit is met exactly, so
/// his price may pay for holding him.
pub(super) struct Prices {
    days: usize,
    positions: usize,
    /// Players in play.
    n: usize,
    /// How many lags are priced: 2 up to `lags + 1` days. A longer wait is left to the search.
    lags: usize,
    of: Vec<f64>,
    /// How much of each there is.
    limit: Vec<f64>,
    /// The prices that can be other than 0, and whether each is one of them.
    active: Vec<u32>,
    is_active: Vec<bool>,
    may_pay: Vec<bool>,
    /// Lowering the ceiling: how much of each is left over at the current prices (below 0: too much
    /// is used), and how fast each price is moving.
    left: Vec<f64>,
    speed: Vec<f64>,
    /// The players and returns whose `left` was changed by the last look.
    used: Vec<u32>,
}

impl Prices {
    /// The day a price is for, and what it is for.
    fn what(&self, q: usize) -> (usize, Shared) {
        let days = self.days;
        if q < self.at_adds() {
            return (q / SLOTS, Shared::Seat);
        }
        if q < self.at_positions() {
            return (q - self.at_adds(), Shared::Add);
        }
        if q < self.at_players() {
            let q = q - self.at_positions();
            return (q % days, Shared::Position(q / days));
        }
        let q = q - self.at_players();
        let (table, q) = (q / (days * self.n), q % (days * self.n));
        let (day, i) = (q / self.n, q % self.n);
        (day, if table == 0 { Shared::Player(i) } else { Shared::Return { lag: table + 1, i } })
    }

    fn at_adds(&self) -> usize {
        self.days * SLOTS
    }

    fn at_positions(&self) -> usize {
        self.at_adds() + self.days
    }

    fn at_players(&self) -> usize {
        self.at_positions() + self.positions * self.days
    }

    fn seat(&self, day: usize, slot: usize) -> usize {
        day * SLOTS + slot
    }

    fn position(&self, day: usize, limit: usize) -> usize {
        self.at_positions() + limit * self.days + day
    }

    fn player(&self, day: usize, i: usize) -> usize {
        self.at_players() + day * self.n + i
    }

    /// The return on `day` of a player held `lag` days before.
    fn back(&self, day: usize, lag: usize, i: usize) -> usize {
        self.at_players() + ((lag - 1) * self.days + day) * self.n + i
    }

    /// The lags a player held on `day` has a price for, with the day each falls on.
    fn returns_from(&self, day: usize) -> impl Iterator<Item = (usize, usize)> {
        let days = self.days;
        (2..=self.lags + 1).map(move |lag| (lag, day + lag)).take_while(move |&(_, back)| back < days)
    }

    /// A table of no prices for the players in play.
    fn none(p: &Problem, n: usize) -> Self {
        // three lags at most: past them the table grows and the ceiling hardly moves
        let lags = p.rehold.saturating_sub(1).min(p.days - 1).min(3);
        let mut prices = Prices {
            days: p.days,
            positions: p.room.len(),
            n,
            lags,
            of: vec![],
            limit: vec![],
            active: vec![],
            is_active: vec![],
            may_pay: vec![],
            left: vec![],
            speed: vec![],
            used: vec![],
        };
        let size = prices.at_players() + (1 + lags) * p.days * n;
        prices.of = vec![0.0; size];
        prices.limit = vec![1.0; size];
        prices.is_active = vec![false; size];
        prices.may_pay = vec![false; size];
        for d in 0..p.days {
            for (slot, &seats) in p.seats.iter().enumerate() {
                let q = prices.seat(d, slot);
                prices.limit[q] = seats as f64;
                if seats > 0 {
                    prices.activate(q);
                }
            }
            let q = prices.at_adds() + d;
            prices.limit[q] = p.day_caps[d] as f64;
            if p.day_caps[d] < p.spots as i64 {
                prices.activate(q);
            }
            for (limit, room) in p.room.iter().enumerate() {
                let q = prices.position(d, limit);
                prices.limit[q] = room[d] as f64;
                prices.activate(q);
            }
        }
        prices.left = prices.limit.clone();
        prices.speed = vec![0.0; size];
        prices
    }

    /// The first prices: each seat costs what the rest of the roster would lose without it.
    pub fn new(p: &Problem, play: &InPlay, rest: &[DayLineup]) -> Self {
        let mut prices = Self::none(p, play.n);
        for (d, lineup) in rest.iter().enumerate() {
            for slot in (0..SLOTS).filter(|&slot| p.seats[slot] > 0) {
                let q = prices.seat(d, slot);
                prices.of[q] = (lineup.seat_worth(slot) * p.weight) as f64;
            }
        }
        prices.keep_players(p, play);
        prices
    }

    /// The same prices for fewer players.
    fn carried_to(&self, p: &Problem, was: &InPlay, play: &InPlay) -> Self {
        let mut prices = Self::none(p, play.n);
        prices.of[..self.at_players()].copy_from_slice(&self.of[..self.at_players()]);
        let place = |i: usize| Some(play.place[was.ids[i] as usize]).filter(|&to| to != NOBODY).map(usize::from);
        for &q in &self.active {
            let to = match self.what(q as usize) {
                // struck out of a day, a player leaves his price for it behind, not those for coming back
                (day, Shared::Player(i)) => {
                    place(i).filter(|&i| play.hold[day * play.n + i] == 0.0).map(|i| prices.player(day, i))
                }
                (day, Shared::Return { lag, i }) => place(i).map(|i| prices.back(day, lag, i)),
                _ => None,
            };
            if let Some(to) = to.filter(|_| self.of[q as usize] != 0.0) {
                prices.of[to] = self.of[q as usize];
                prices.activate(to);
            }
        }
        prices.keep_players(p, play);
        prices
    }

    /// The players who must keep their spots are priced from the start, and either way.
    fn keep_players(&mut self, p: &Problem, play: &InPlay) {
        for d in 0..p.days {
            for j in p.kept_on(d) {
                let q = self.player(d, play.place[j as usize] as usize);
                self.may_pay[q] = true;
                self.activate(q);
            }
        }
    }

    fn activate(&mut self, q: usize) {
        if !self.is_active[q] {
            self.is_active[q] = true;
            self.active.push(q as u32);
        }
    }

    /// Everything left over, before anybody uses anything.
    fn clear_use(&mut self) {
        for &q in self.used.iter().chain(&self.active) {
            self.left[q as usize] = self.limit[q as usize];
        }
        self.used.clear();
    }

    fn take(&mut self, q: usize) {
        self.left[q] -= 1.0;
        if q >= self.at_players() {
            self.used.push(q as u32);
        }
    }

    /// Prices what two spots both used, now that it has happened.
    fn price_clashes(&mut self) {
        for at in 0..self.used.len() {
            let q = self.used[at] as usize;
            if self.left[q] < 0.0 {
                self.activate(q);
            }
        }
    }

    /// Moves every price against what is left over: up where too much is used. Each keeps nine tenths
    /// of its last move's speed, which carries the prices along the narrow valleys they get stuck in.
    /// `reach` over the speeds' size squared is the step.
    fn move_on(&mut self, reach: f64) {
        const KEPT_SPEED: f64 = 0.9;
        let mut size = 0.0;
        for &q in &self.active {
            let q = q as usize;
            // a price at 0 with some left over stays there
            let stays = self.of[q] <= 0.0 && !self.may_pay[q];
            let push = if stays && self.left[q] > 0.0 { 0.0 } else { self.left[q] };
            let speed = push + KEPT_SPEED * self.speed[q];
            self.speed[q] = if stays && speed > 0.0 { 0.0 } else { speed };
            size += self.speed[q] * self.speed[q];
        }
        if size == 0.0 {
            return;
        }
        for &q in &self.active {
            let q = q as usize;
            let price = self.of[q] - reach / size * self.speed[q];
            self.of[q] = if self.may_pay[q] { price } else { price.max(0.0) };
        }
    }
}

/// Each spot planned alone at the current prices, from every day on.
pub(super) struct Tables {
    /// The adds counted: 0 when they can't run out (`free`), and every value is then for any number.
    pub most: usize,
    pub free: bool,
    /// What the day's shared things and the rest of the roster come to, whatever the spots do.
    fixed: Vec<f64>,
    /// `fixed` from each day to the end.
    pub fixed_from: Vec<f64>,
    /// What an add costs each day.
    cost: Vec<f64>,
    /// What each player in a spot makes on the day, after prices; `NEVER` when he can't hold it.
    makes: Vec<f64>,
    /// `InPlay::add` less the price of being back that soon.
    add: Vec<f64>,
    /// `[(day * (most + 1) + adds) * n + i]`: the best from the day on for a spot holding i that day,
    /// with that many adds left after it.
    stay: Vec<f64>,
    /// The same for a spot that adds the best player there is that day, his add paid.
    fresh: Vec<ByAdds>,
    /// The cheapest seat for each group each day, and its slot.
    seat: Vec<(f64, usize)>,
    /// For the search, each day: the players who can be added and how much less than the best of them
    /// they leave possible at least, closest first; and what 0, 1, 2... adds that day come to.
    pub newcomers: Vec<Vec<(f64, u16)>>,
    pub adding: Vec<Vec<ByAdds>>,
}

/// The cheapest of a day's seats that a player may fill.
fn cheapest(prices: &[f64], slots: u16) -> (f64, usize) {
    slots_of(slots)
        .fold((f64::INFINITY, 0), |best, slot| if prices[slot] < best.0 { (prices[slot], slot) } else { best })
}

impl Tables {
    pub fn new(p: &Problem, play: &InPlay) -> Self {
        let free = p.adds_never_run_out();
        let most = if free { 0 } else { p.adds as usize };
        let cells = p.days * play.n;
        Tables {
            most,
            free,
            fixed: vec![0.0; p.days],
            fixed_from: vec![0.0; p.days + 1],
            cost: vec![0.0; p.days],
            makes: vec![0.0; cells],
            add: vec![0.0; cells],
            stay: vec![0.0; cells * (most + 1)],
            fresh: vec![[NEVER; MOST_ADDS + 1]; p.days],
            seat: vec![(0.0, 0); p.days * play.groups.len()],
            newcomers: vec![vec![]; p.days],
            adding: vec![vec![]; p.days],
        }
    }

    /// An add leaves one fewer, unless they are free.
    pub fn an_add(&self) -> usize {
        usize::from(!self.free)
    }

    /// The most adds that can matter after the day's own.
    fn useful(&self, day: usize) -> usize {
        self.most.min(self.fixed.len() - 1 - day)
    }

    fn staying(&self, n: usize, day: usize, adds: usize) -> &[f64] {
        let row = day * (self.most + 1) + adds.min(self.useful(day));
        &self.stay[row * n..(row + 1) * n]
    }

    /// The best from `day` on for a spot that keeps i that day, by the adds left.
    pub fn if_kept(&self, n: usize, day: usize, i: usize) -> ByAdds {
        let mut out = [NEVER; MOST_ADDS + 1];
        (0..=self.most).for_each(|a| out[a] = self.staying(n, day, a)[i]);
        out
    }

    /// The best from `day` on for a spot that held i the day before, by the adds left.
    pub fn ahead(&self, n: usize, day: usize, i: usize) -> ByAdds {
        if day == self.fixed.len() {
            return nothing(self.most);
        }
        let mut out = self.if_kept(n, day, i);
        for (best, switch) in out[self.an_add()..=self.most].iter_mut().zip(&self.fresh[day]) {
            *best = best.max(*switch);
        }
        out
    }
}

impl Solver<'_> {
    /// The ceiling at the current prices, with each spot's own best plans behind it.
    fn ceiling(&mut self) -> f64 {
        self.charge();
        self.plan_spots();
        let starts = self.starts();
        let (first, others) = starts[..self.p.spots].split_first().expect("at least one spot");
        let together = others.iter().fold(*first, |all, spot| together(&all, spot, self.tables.most));
        self.tables.fixed.iter().sum::<f64>() + together[self.tables.most]
    }

    /// Each spot's best from the first day on.
    fn starts(&self) -> [ByAdds; MAX_SPOTS] {
        let mut starts = [[NEVER; MOST_ADDS + 1]; MAX_SPOTS];
        for (k, start) in starts[..self.p.spots].iter_mut().enumerate() {
            *start = self.tables.ahead(self.play.n, 0, self.play.place[k] as usize);
        }
        starts
    }

    /// What each player makes in a spot each day after the prices, and what the prices come to.
    fn charge(&mut self) {
        let (p, play, prices, t) = (self.p, &self.play, &self.prices, &mut self.tables);
        let n = play.n;
        t.fixed.fill(0.0);
        t.add.copy_from_slice(&play.add);
        (0..p.days).for_each(|d| t.cost[d] = p.cost(d) as f64);
        let mut charge = vec![0.0; p.days * n];
        for &q in &prices.active {
            let price = prices.of[q as usize];
            if price == 0.0 {
                continue;
            }
            let (d, shared) = prices.what(q as usize);
            t.fixed[d] += price * prices.limit[q as usize];
            match shared {
                Shared::Seat => {}
                Shared::Add => t.cost[d] += price,
                Shared::Position(limit) => {
                    for (i, &j) in play.ids.iter().enumerate() {
                        if p.players[j as usize].position == Some(limit) {
                            charge[d * n + i] += price;
                        }
                    }
                }
                Shared::Player(i) => charge[d * n + i] += price,
                Shared::Return { lag, i } => {
                    t.add[d * n + i] -= price;
                    if d >= lag {
                        charge[(d - lag) * n + i] += price;
                    }
                }
            }
        }
        for d in 0..p.days {
            let seats = &prices.of[d * SLOTS..(d + 1) * SLOTS];
            // the rest of the roster starts whoever is worth more than his seat
            let surplus = p.rest[d]
                .iter()
                .filter(|r| r.0 > 0 && r.1 != 0)
                .map(|&(units, slots)| ((units * p.weight) as f64 - cheapest(seats, slots).0).max(0.0));
            t.fixed[d] += surplus.sum::<f64>() - self.days.rest[d].total as f64 * p.weight as f64;
            for (g, group) in play.groups.iter().enumerate() {
                let seat = if group.slots[d] == 0 { (0.0, 0) } else { cheapest(seats, group.slots[d]) };
                t.seat[d * play.groups.len() + g] = seat;
                let row = d * n + group.start..d * n + group.end;
                let known = play.starts[row.clone()].iter().zip(&charge[row.clone()]).zip(&play.hold[row.clone()]);
                for (makes, ((starts, charge), hold)) in t.makes[row].iter_mut().zip(known) {
                    *makes = (starts - seat.0).max(0.0) - charge + hold;
                }
            }
        }
    }

    /// Every spot's best plan from every day on, last day first.
    fn plan_spots(&mut self) {
        let (days, n, t) = (self.p.days, self.play.n, &mut self.tables);
        let (rows, an_add) = (t.most + 1, t.an_add());
        self.work.spend(days * rows * n);
        for d in (0..days).rev() {
            let useful = t.useful(d);
            let (upto, after) = t.stay.split_at_mut((d + 1) * rows * n);
            let today = &mut upto[d * rows * n..];
            let makes = &t.makes[d * n..(d + 1) * n];
            for a in 0..=useful {
                let row = &mut today[a * n..(a + 1) * n];
                if d + 1 == days {
                    row.copy_from_slice(makes);
                } else {
                    // tomorrow he stays, or the spot adds the best there is
                    let tomorrow = a.min(t.most.min(days - 2 - d));
                    let switch = if a >= an_add { t.fresh[d + 1][a - an_add] } else { NEVER };
                    let stays = &after[tomorrow * n..(tomorrow + 1) * n];
                    for ((best, makes), stays) in row.iter_mut().zip(makes).zip(stays) {
                        *best = makes + if *stays > switch { *stays } else { switch };
                    }
                }
                t.fresh[d][a] = largest_sum(row, &t.add[d * n..(d + 1) * n]) - t.cost[d];
            }
            let most = t.fresh[d][useful];
            t.fresh[d][useful + 1..rows].fill(most);
        }
    }

    /// What the spots' best plans use of everything shared, against how much there is.
    fn count_use(&mut self) {
        let (p, play, t, prices) = (self.p, &self.play, &self.tables, &mut self.prices);
        let (n, an_add) = (play.n, t.an_add());
        prices.clear_use();
        for d in 0..p.days {
            for &(units, slots) in p.rest[d].iter().filter(|r| r.0 > 0 && r.1 != 0) {
                let (price, slot) = cheapest(&prices.of[d * SLOTS..(d + 1) * SLOTS], slots);
                if (units * p.weight) as f64 > price {
                    prices.take(prices.seat(d, slot));
                }
            }
        }
        // the adds shared out among the spots, last spot first
        let starts = self.starts();
        let (prices, t) = (&mut self.prices, &self.tables);
        let mut upto = vec![starts[0]];
        for k in 1..p.spots {
            upto.push(together(&upto[k - 1], &starts[k], t.most));
        }
        let mut left = t.most;
        for k in (0..p.spots).rev() {
            let mut adds = left;
            if k > 0 {
                let worth = |a: usize| starts[k][a] + upto[k - 1][left - a];
                adds = (0..=left).fold(0, |best, a| if worth(a) > worth(best) { a } else { best });
            }
            left -= adds;
            let mut i = play.place[k] as usize;
            for d in 0..p.days {
                if adds >= an_add && t.fresh[d][adds - an_add] > t.staying(n, d, adds)[i] {
                    adds -= an_add;
                    let (stay, add) = (t.staying(n, d, adds), &t.add[d * n..(d + 1) * n]);
                    let with = |i: usize| stay[i] + add[i];
                    i = (0..n).fold(0, |best, i| if with(i) > with(best) { i } else { best });
                    prices.take(prices.at_adds() + d);
                    for lag in (2..=prices.lags + 1).filter(|&lag| lag <= d) {
                        prices.take(prices.back(d, lag, i));
                    }
                }
                for (lag, back) in prices.returns_from(d) {
                    prices.take(prices.back(back, lag, i));
                }
                if let Some(limit) = p.players[play.ids[i] as usize].position {
                    prices.take(prices.position(d, limit));
                }
                prices.take(prices.player(d, i));
                let g = play.group_of[i];
                let (price, slot) = t.seat[d * play.groups.len() + g];
                if play.groups[g].slots[d] != 0 && play.starts[d * n + i] > price {
                    prices.take(prices.seat(d, slot));
                }
            }
        }
    }

    /// Moves the prices to lower the ceiling, for so many steps at most, and leaves them at the lowest
    /// it got (a subgradient method). The step aims at the best plan so far; `pace` is how much of the
    /// way it goes, less each time the ceiling hasn't come down for 25 steps.
    pub(super) fn lower_ceiling(&mut self, best: i64, steps: usize, pace: &mut f64) {
        *pace = pace.max(0.3);
        self.prices.speed.fill(0.0);
        let mut lowest = (f64::INFINITY, self.prices.of.clone());
        let mut waited = 0;
        for _ in 0..steps {
            let ceiling = self.ceiling();
            if ceiling < lowest.0 - 1e-6 {
                lowest.0 = ceiling;
                for &q in &self.prices.active {
                    lowest.1[q as usize] = self.prices.of[q as usize];
                }
                waited = 0;
            } else {
                waited += 1;
                if waited == 25 {
                    (*pace, waited) = (*pace * 0.7, 0);
                }
            }
            if ceiling - (best as f64) < 1.0 - super::SLACK || self.work.is_spent() {
                break;
            }
            self.count_use();
            self.prices.price_clashes();
            self.prices.move_on(*pace * (ceiling - best as f64));
        }
        self.prices.of = lowest.1;
    }

    /// The ceiling at the current prices, and what the search reads at them.
    pub(super) fn fill_tables(&mut self) -> f64 {
        let ceiling = self.ceiling();
        let (p, n, t) = (self.p, self.play.n, &mut self.tables);
        for d in (0..p.days).rev() {
            t.fixed_from[d] = t.fixed_from[d + 1] + t.fixed[d];
        }
        for d in 0..p.days {
            let mut newcomers: Vec<(f64, u16)> = Vec::with_capacity(n);
            for i in (0..n).filter(|&i| t.add[d * n + i] > HOPELESS) {
                let lost = |a: usize| t.fresh[d][a] + t.cost[d] - t.add[d * n + i] - t.staying(n, d, a)[i];
                let least = (0..=t.useful(d)).map(lost).fold(f64::INFINITY, f64::min);
                if least < -HOPELESS {
                    newcomers.push((least, i as u16));
                }
            }
            newcomers.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            t.newcomers[d] = newcomers;
            // one add uses one of the adds left, then its spot goes on with the rest
            let mut one = t.fresh[d];
            if !t.free {
                one.copy_within(..t.most, 1);
                one[0] = NEVER;
            }
            let mut adding = vec![nothing(t.most)];
            for q in 0..(p.spots as i64).min(p.day_caps[d]) as usize {
                adding.push(together(&adding[q], &one, t.most));
            }
            t.adding[d] = adding;
        }
        ceiling
    }

    /// Strikes out the players and days no plan worth `to_beat` can use: the best the spots could do
    /// with him there falls short. True when it struck any out. Reads the tables as `fill_tables` left
    /// them; they need filling again after.
    pub(super) fn strike_out(&mut self, to_beat: f64) -> bool {
        let (p, play, t) = (self.p, &self.play, &self.tables);
        let (n, rows, an_add) = (play.n, t.most + 1, t.an_add());
        self.work.spend(p.spots * p.days * n * rows * (rows + 1) / 2);
        let starts = self.starts();
        // the most the spots make together when one of them holds i on day d
        let mut most = vec![NEVER; p.days * n];
        for k in 0..p.spots {
            let others = (0..p.spots).filter(|&o| o != k);
            let others = others.fold(nothing(t.most), |all, o| together(&all, &starts[o], t.most));
            // the best this spot can have made before day d, by the adds used: holding i on the day
            let mut upto = vec![NEVER; rows * n];
            upto[play.place[k] as usize] = 0.0;
            for d in 0..p.days {
                let today = d * n..(d + 1) * n;
                let mut anyone = [NEVER; MOST_ADDS + 1];
                for (a, row) in upto.chunks_exact_mut(n).enumerate() {
                    if d > 0 {
                        row.iter_mut().zip(&t.makes[(d - 1) * n..d * n]).for_each(|(best, makes)| *best += makes);
                    }
                    anyone[a] = row.iter().copied().fold(NEVER, f64::max);
                }
                for (a, row) in upto.chunks_exact_mut(n).enumerate() {
                    let added = if a >= an_add { anyone[a - an_add] - t.cost[d] } else { NEVER };
                    let may = t.add[today.clone()].iter().zip(&play.hold[today.clone()]);
                    for (best, (add, hold)) in row.iter_mut().zip(may) {
                        *best = best.max(added + add) + hold;
                    }
                }
                // with the adds the other spots leave it after the day
                for (used, row) in upto.chunks_exact(n).enumerate() {
                    for after in 0..rows - used {
                        let others = others[t.most - used - after];
                        let from_here = row.iter().zip(t.staying(n, d, after));
                        for (most, (upto, after)) in most[today.clone()].iter_mut().zip(from_here) {
                            *most = most.max(upto + after + others);
                        }
                    }
                }
            }
        }
        let mut struck = play.struck.clone();
        let mut any = false;
        for d in 0..p.days {
            for (i, &j) in play.ids.iter().enumerate() {
                if play.hold[d * n + i] == 0.0 && t.fixed_from[0] + most[d * n + i] < to_beat {
                    struck[j as usize] |= 1 << d;
                    any = true;
                }
            }
        }
        if any {
            let play = InPlay::without(p, struck);
            self.prices = self.prices.carried_to(p, &self.play, &play);
            self.tables = Tables::new(p, &play);
            self.play = play;
        }
        any
    }

    /// The price a player held on `day` pays for coming back later: what the ceiling charges a plan
    /// that holds him then, for the days after `day`.
    pub(super) fn return_prices(&self, day: usize, i: usize) -> f64 {
        self.prices.returns_from(day).map(|(lag, back)| self.prices.of[self.prices.back(back, lag, i)]).sum()
    }
}
