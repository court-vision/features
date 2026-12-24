//! Plans built day by day, each part-plan judged by the most it could still come to at the current
//! prices: a narrow pass for a good plan, and a search of everything that could beat the best one.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use super::bound::{nothing, together, together_with, ByAdds};
use super::{Held, Solver, MAX_SPOTS, NOBODY, SLACK};

/// The most part-plans a search may hold at once: about 100 bytes each.
const MOST_NODES: usize = 100_000;
/// What the search does, in nanoseconds (`Work`): one choice of who leaves, one newcomer looked at, one
/// part-plan judged and, for each spot, the adds left shared out with it.
const PER_LEAVE: usize = 450;
const PER_NEWCOMER: usize = 50;
const PER_NODE: usize = 700;

/// A plan up to some day.
#[derive(Clone)]
struct Node {
    /// Who holds the spots now.
    held: Held,
    /// The players dropped, each with the first day he can be back, when that could still matter.
    waiting: Vec<(u16, u8)>,
    adds: usize,
    /// What it is worth so far, and the most a whole plan that starts this way can be.
    worth: i64,
    most: f64,
    /// The node it goes on from.
    before: u32,
}

/// The part-plans a day's choices give.
struct Layer {
    nodes: Vec<Node>,
    /// What a part-plan has to be able to come to, to be let in.
    to_beat: f64,
    /// Only the best this many are kept, one for the same holders and adds.
    keep: usize,
    /// Only this many of the day's closest newcomers are looked at.
    newcomers: usize,
    /// How many more part-plans may be judged. At 0 the layer is cut short.
    looks: usize,
}

impl Layer {
    fn push(&mut self, node: Node) {
        self.nodes.push(node);
        if self.nodes.len() / 3 >= self.keep {
            self.trim();
            if self.nodes.len() == self.keep {
                self.to_beat = self.to_beat.max(self.nodes[self.keep - 1].most);
            }
        }
    }

    /// Leaves the best, best first.
    fn trim(&mut self) {
        let order = |a: &Node, b: &Node| b.most.total_cmp(&a.most).then(a.held.cmp(&b.held)).then(a.adds.cmp(&b.adds));
        self.nodes.sort_unstable_by(order);
        let mut kept: Vec<Node> = Vec::with_capacity(self.keep);
        for node in self.nodes.drain(..) {
            if kept.len() < self.keep && !kept.iter().any(|k| k.held == node.held && k.adds == node.adds) {
                kept.push(node);
            }
        }
        self.nodes = kept;
    }
}

/// The outcome of a search.
pub(super) enum Found {
    /// The best plan there is, better than the best so far.
    Better(Vec<Held>),
    /// Nothing beats the best so far.
    Nothing,
    /// More to look at than allowed.
    TooMuch,
}

/// A node waiting its turn: the most it could come to first, then the furthest along.
struct Turn {
    most: f64,
    day: usize,
    node: u32,
}

impl Ord for Turn {
    fn cmp(&self, other: &Self) -> Ordering {
        self.most.total_cmp(&other.most).then(self.day.cmp(&other.day)).then(other.node.cmp(&self.node))
    }
}

impl PartialOrd for Turn {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Turn {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Turn {}

/// The day being decided for one node: what every choice for it shares.
struct Day<'n> {
    day: usize,
    from: &'n Node,
    node: u32,
    adds_left: usize,
    /// What the players held the day before have paid already for coming back later: known by now, so
    /// no longer part of what is still possible.
    paid: f64,
}

/// Which spots' players leave, and the most that can come to.
struct Leave {
    most: f64,
    spots: u32,
    count: usize,
}

impl Solver<'_> {
    fn first_node(&self) -> Node {
        Node { held: self.p.now(), waiting: vec![], adds: 0, worth: 0, most: f64::INFINITY, before: 0 }
    }

    /// Every way to decide `day` from a node that could still come to `next.to_beat`, added to `next`.
    fn go_on(&mut self, from: &Node, node: u32, day: usize, next: &mut Layer) {
        let (n, t) = (self.play.n, &self.tables);
        let held = &from.held[..self.p.spots];
        let adds_left = if t.free { 0 } else { self.p.adds as usize - from.adds };
        let paid = match day.checked_sub(1) {
            None => 0.0,
            Some(eve) => held.iter().map(|&j| self.return_prices(eve, self.play.place[j as usize] as usize)).sum(),
        };
        let today = Day { day, from, node, adds_left, paid };
        let head = from.worth as f64 + t.fixed_from[day] - paid;

        // who leaves: each spot's player goes, or stays when he may
        let kept: Vec<Option<ByAdds>> =
            held.iter().map(|&j| self.play.holding(day, j).map(|i| t.if_kept(n, day, i))).collect();
        let most_adds = (t.adding[day].len() - 1).min(if t.free { usize::MAX } else { adds_left });
        let mut leaves: Vec<Leave> = Vec::new();
        let mut open = vec![(0, 0u32, 0, nothing(t.most))];
        while let Some((spot, spots, count, stay)) = open.pop() {
            self.work.spend(PER_LEAVE);
            if spot == held.len() {
                let most = head + together_with(&stay, &t.adding[day][count], adds_left);
                if most >= next.to_beat {
                    leaves.push(Leave { most, spots, count });
                }
                continue;
            }
            let must_stay =
                held[spot] < self.p.spots as u16 && self.p.players[held[spot] as usize].kept >> day & 1 == 1;
            if count < most_adds && !must_stay {
                open.push((spot + 1, spots | 1 << spot, count + 1, stay));
            }
            if let Some(kept) = &kept[spot] {
                open.push((spot + 1, spots, count, together(&stay, kept, adds_left)));
            }
        }
        leaves.sort_unstable_by(|a, b| b.most.total_cmp(&a.most).then(a.spots.cmp(&b.spots)));
        for leave in &leaves {
            let mut spots = [NOBODY; MAX_SPOTS];
            let mut staying = 0;
            for (spot, &j) in held.iter().enumerate() {
                if leave.spots >> spot & 1 == 0 {
                    spots[staying] = j;
                    staying += 1;
                }
            }
            self.fill_spots(&today, leave, (spots, staying), 0, leave.most, next);
        }
    }

    /// Fills the spots left open with the day's newcomers, closest first, each later in that order
    /// than the one before him. `held` is who holds the spots filled so far, and how many; `most` the
    /// most the choice can still come to.
    fn fill_spots(
        &mut self,
        today: &Day,
        leave: &Leave,
        (mut held, filled): (Held, usize),
        start: usize,
        most: f64,
        next: &mut Layer,
    ) {
        if filled == self.p.spots {
            next.looks = next.looks.saturating_sub(1);
            held[..filled].sort_unstable();
            if let Some(node) = self.judge(today, leave, held, next.to_beat) {
                next.push(node);
            }
            return;
        }
        for at in start..self.tables.newcomers[today.day].len().min(next.newcomers) {
            self.work.spend(PER_NEWCOMER);
            let (lost, i) = self.tables.newcomers[today.day][at];
            if most - lost < next.to_beat || next.looks == 0 {
                return;
            }
            let j = self.play.ids[i as usize];
            let still_waiting = today.from.waiting.iter().any(|&(who, back)| who == j && back as usize > today.day);
            if !still_waiting && !today.from.held.contains(&j) {
                held[filled] = j;
                self.fill_spots(today, leave, (held, filled + 1), at + 1, most - lost, next);
            }
        }
    }

    /// The part-plan that has these players hold the spots today, when it keeps the rules the prices
    /// only charge for and could still come to `to_beat`.
    fn judge(&mut self, today: &Day, leave: &Leave, held: Held, to_beat: f64) -> Option<Node> {
        let (p, day, from) = (self.p, today.day, today.from);
        let spots = &held[..p.spots];
        self.work.spend(PER_NODE + p.spots * (today.adds_left + 1).pow(2));
        if !p.has_room(day, spots) || !p.kept_on(day).all(|j| spots.contains(&j)) {
            return None;
        }
        let worth = from.worth + self.days.units(day, &held) * p.weight - leave.count as i64 * p.cost(day);
        let (n, play, t) = (self.play.n, &self.play, &self.tables);
        let adds = leave.count * t.an_add();
        let left = today.adds_left - adds;
        let places = spots.iter().map(|&j| play.place[j as usize] as usize);
        let ahead = places.clone().fold(nothing(t.most), |all, i| together(&all, &t.ahead(n, day + 1, i), left));
        let paid: f64 = places.map(|i| self.return_prices(day, i)).sum();
        let most = worth as f64 + t.fixed_from[day + 1] + ahead[left] - today.paid - paid;
        if most < to_beat {
            return None;
        }
        let mut waiting: Vec<(u16, u8)> = from.waiting.iter().copied().filter(|w| w.1 as usize > day + 1).collect();
        let dropped = (0..p.spots).filter(|spot| leave.spots >> spot & 1 == 1).map(|spot| from.held[spot]);
        waiting.extend(dropped.map(|j| (j, (day + p.rehold) as u8)));
        // a player no better plan would add back in time needs no note
        waiting.retain(|&(j, back)| {
            let i = play.place[j as usize];
            i != NOBODY && (day + 1..(back as usize).min(p.days)).any(|d| play.add[d * n + i as usize] == 0.0)
        });
        waiting.sort_unstable();
        Some(Node { held, waiting, adds: from.adds + adds, worth, most, before: today.node })
    }

    /// A good plan, built day by day keeping only the `keep` best part-plans.
    pub(super) fn along_the_prices(&mut self, keep: usize) -> Option<Vec<Held>> {
        let mut days: Vec<Vec<Node>> = vec![vec![self.first_node()]];
        for d in 0..self.p.days {
            let mut next = Layer { nodes: vec![], to_beat: f64::NEG_INFINITY, keep, newcomers: 8, looks: usize::MAX };
            for (i, node) in days[d].iter().enumerate() {
                self.go_on(node, i as u32, d, &mut next);
            }
            next.trim();
            days.push(next.nodes);
        }
        let mut at = 0;
        let mut plan = Vec::with_capacity(self.p.days);
        for nodes in days[1..].iter().rev() {
            let node = nodes.get(at)?;
            plan.push(node.held);
            at = node.before as usize;
        }
        plan.reverse();
        Some(plan)
    }

    /// Looks for the best plan worth `to_beat`, the part-plans that could come to most first, deciding
    /// at most `turns` of them.
    pub(super) fn search(&mut self, to_beat: f64, turns: usize) -> Found {
        let most_nodes = MOST_NODES.min(turns * 40);
        let mut nodes = vec![self.first_node()];
        let mut waiting = BinaryHeap::from([Turn { most: f64::INFINITY, day: 0, node: 0 }]);
        // by day and holders, the part-plans none of the others there beats
        let mut standing: HashMap<(usize, Held), Vec<u32>> = HashMap::new();
        let mut taken = 0;
        while let Some(Turn { day, node, .. }) = waiting.pop() {
            if day == self.p.days {
                return Found::Better(path(&nodes, node));
            }
            let from = nodes[node as usize].clone();
            if day > 0 && !standing[&(day, from.held)].contains(&node) {
                continue;
            }
            taken += 1;
            if taken > turns || nodes.len() > most_nodes || self.work.is_spent() {
                return Found::TooMuch;
            }
            let everyone = usize::MAX;
            let mut next = Layer {
                nodes: vec![],
                to_beat: to_beat - SLACK,
                keep: everyone,
                newcomers: everyone,
                looks: most_nodes,
            };
            self.go_on(&from, node, day, &mut next);
            if next.looks == 0 {
                return Found::TooMuch;
            }
            for new in next.nodes {
                let rivals = standing.entry((day + 1, new.held)).or_default();
                if rivals.iter().any(|&r| beats(&nodes[r as usize], &new)) {
                    continue;
                }
                rivals.retain(|&r| !beats(&new, &nodes[r as usize]));
                rivals.push(nodes.len() as u32);
                waiting.push(Turn { most: new.most, day: day + 1, node: nodes.len() as u32 });
                nodes.push(new);
            }
        }
        Found::Nothing
    }
}

/// Of two part-plans with the same holders on the same day: a is worth no less, has used no more adds
/// and keeps nobody waiting longer, so whatever b goes on to do, a can too.
fn beats(a: &Node, b: &Node) -> bool {
    a.adds <= b.adds
        && a.worth >= b.worth
        && a.waiting.iter().all(|&(j, back)| b.waiting.iter().any(|&(other, longer)| other == j && longer >= back))
}

fn path(nodes: &[Node], last: u32) -> Vec<Held> {
    let mut plan = Vec::new();
    let mut at = last;
    while at != 0 {
        plan.push(nodes[at as usize].held);
        at = nodes[at as usize].before;
    }
    plan.reverse();
    plan
}
