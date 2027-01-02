//! A plan bettered one spot at a time: each spot's run of players is planned again, exactly, with the
//! others' left as they are, until no spot can be bettered alone.

use super::bound::NEVER;
use super::{Held, Solver, MAX_SPOTS, NOBODY};

/// Working out what one player adds to one day, in nanoseconds (`Work`).
const PER_GAIN: usize = 60;
/// How often one spot is planned again when its best run breaks a rule about coming back.
const TRIES: usize = 6;

impl Solver<'_> {
    /// The plan bettered as far as one spot at a time goes, or the work allowed, and what it is worth.
    pub(super) fn polish(&mut self, mut plan: Vec<Held>) -> (Vec<Held>, i64) {
        let spots = self.p.spots;
        let mut worth = self.days.worth(&plan);
        let (mut spot, mut unchanged) = (0, 0);
        while unchanged < spots && !self.work.is_spent() {
            unchanged += 1;
            if let Some(better) = self.replan(&plan, spot) {
                let new = self.days.worth(&better);
                if new > worth {
                    (plan, worth, unchanged) = (better, new, 0);
                }
            }
            spot = (spot + 1) % spots;
        }
        (plan, worth)
    }

    /// Which spot each player of the plan holds: `[day][spot]`. A spot whose player leaves takes one
    /// who arrives that day.
    fn by_spot(&self, plan: &[Held]) -> Vec<Held> {
        let spots = self.p.spots;
        let mut now = self.p.now();
        let mut rows = Vec::with_capacity(plan.len());
        for held in plan {
            let held = &held[..spots];
            let mut arriving = held.iter().filter(|j| !now[..spots].contains(j)).copied().collect::<Vec<_>>();
            for holder in &mut now[..spots] {
                if !held.contains(holder) {
                    *holder = arriving.pop().expect("a spot's leaver needs an arrival");
                }
            }
            rows.push(now);
        }
        rows
    }

    /// The plan with this spot's run of players the best there is beside the others'. None when every
    /// run tried breaks a rule, or the work is spent.
    fn replan(&mut self, plan: &[Held], spot: usize) -> Option<Vec<Held>> {
        let (p, play) = (self.p, &self.play);
        let (days, n) = (p.days, play.n);
        let rows = self.by_spot(plan);
        let others = |d: usize| rows[d][..p.spots].iter().copied().enumerate().filter(move |&(k, _)| k != spot);

        // the adds the other spots make, and what is left for this one
        let eve = |d: usize, k: usize| if d == 0 { k as u16 } else { rows[d - 1][k] };
        let their_adds: Vec<i64> =
            (0..days).map(|d| others(d).filter(|&(k, j)| eve(d, k) != j).count() as i64).collect();
        let left = (p.adds - their_adds.iter().sum::<i64>()).max(0) as usize;
        // with one for every day they can't run out, and aren't counted
        let (left, an_add) = if left >= days { (0, 0) } else { (left, 1) };
        let rungs = left + 1;

        // what each player adds to each day beside the others
        let mut gains = Vec::with_capacity(days * n);
        for d in 0..days {
            let lineup = self.days.lineup_with(d, others(d).map(|(_, j)| j));
            for (i, &j) in play.ids.iter().enumerate() {
                let player = &p.players[j as usize];
                let can = play.hold[d * n + i] == 0.0;
                let gain = || (lineup.gain(player.units[d], player.slots[d]) * p.weight) as f64;
                gains.push(if can { gain() } else { NEVER });
            }
            for (_, j) in others(d) {
                if play.place[j as usize] != NOBODY {
                    gains[d * n + play.place[j as usize] as usize] = NEVER;
                }
            }
        }
        self.work.spend(days * n * PER_GAIN);

        let mut barred: Vec<(usize, u16)> = Vec::new();
        for _ in 0..TRIES {
            if self.work.is_spent() {
                return None;
            }
            self.work.spend(days * n * rungs * 3);
            // `stay[(d * rungs + a) * n + i]`: the best from day d on holding i that day with a adds left
            // after it; `switch[d * rungs + a]`: the same adding the best newcomer that day, and who he is
            let mut stay = vec![NEVER; days * rungs * n];
            let mut switch = vec![(NEVER, 0); days * rungs];
            for d in (0..days).rev() {
                let (today, after) = stay.split_at_mut((d + 1) * rungs * n);
                for a in 0..rungs {
                    let row = &mut today[(d * rungs + a) * n..(d * rungs + a + 1) * n];
                    row.copy_from_slice(&gains[d * n..(d + 1) * n]);
                    if d + 1 < days {
                        let new = if a >= an_add { switch[(d + 1) * rungs + a - an_add].0 } else { NEVER };
                        row.iter_mut()
                            .zip(&after[a * n..(a + 1) * n])
                            .for_each(|(best, stays)| *best += stays.max(new));
                    }
                    if their_adds[d] == p.day_caps[d] {
                        continue;
                    }
                    let best = &mut switch[d * rungs + a];
                    for (i, &worth) in row.iter().enumerate() {
                        let worth = worth - p.cost(d) as f64;
                        if worth > best.0 && play.add[d * n + i] == 0.0 && !barred.contains(&(d, play.ids[i])) {
                            *best = (worth, i);
                        }
                    }
                }
            }
            let (mut i, mut a) = (play.place[spot] as usize, left);
            let mut better = Vec::with_capacity(days);
            for (d, row) in rows.iter().enumerate() {
                if a >= an_add {
                    let (worth, new) = switch[d * rungs + a - an_add];
                    if worth > stay[(d * rungs + a) * n + i] {
                        (i, a) = (new, a - an_add);
                    }
                }
                let mut held: Held = [NOBODY; MAX_SPOTS];
                held[..p.spots].copy_from_slice(&row[..p.spots]);
                held[spot] = play.ids[i];
                held[..p.spots].sort_unstable();
                better.push(held);
            }
            match p.check(&better) {
                Ok(()) => return Some(better),
                // he would be back too soon: plan again without adding him that day
                Err(broken) => barred.push((broken.day, broken.added?)),
            }
        }
        None
    }
}
