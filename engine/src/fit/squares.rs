//! Least squares for the numbers: the misses of the games priced, added up so that where the numbers
//! belong can be read off them, for all the seasons or for all but one.
//!
//! Near where a file's numbers sit, a price moves in proportion to each of them. So the numbers with
//! the smallest squared misses solve one set of equations, and the sums that make it (`Squares`) are
//! added up a stretch of mornings at a time. The seasons the equations are solved for can be picked
//! afterwards, which is what lets every season be scored by a fit that never saw it, at the cost of
//! one pass over the mornings.
//!
//! A number the games say little about stays where it is. Before the seasons are asked, each number is
//! taken to be right, give or take a step (`numbers::Scale`); the games pull it away from there by as
//! much as they know.

/// The sums of one kind of answer.
#[derive(Clone, Debug, Default)]
struct Kind {
    games: f64,
    squared: f64,
    /// How the squared misses fall with each number (half of it).
    toward: Vec<f64>,
    /// And how that changes as each other number moves: one row after the other.
    bend: Vec<f64>,
}

impl Kind {
    fn new(numbers: usize) -> Kind {
        Kind { toward: vec![0.0; numbers], bend: vec![0.0; numbers * numbers], ..Kind::default() }
    }

    fn typical(&self) -> f64 {
        self.squared / self.games.max(1.0)
    }
}

/// A stretch of mornings, added up.
#[derive(Clone, Debug)]
pub struct Squares {
    numbers: usize,
    kinds: Vec<Kind>,
}

impl Squares {
    pub fn new(numbers: usize, kinds: usize) -> Squares {
        Squares { numbers, kinds: vec![Kind::new(numbers); kinds] }
    }

    /// One game: its miss (what happened, less what was said), and what a step of each number that
    /// moves its price adds to what was said.
    pub fn add(&mut self, kind: usize, miss: f64, slopes: &[(usize, f64)]) {
        let sums = &mut self.kinds[kind];
        sums.games += 1.0;
        sums.squared += miss * miss;
        for (i, slope) in slopes {
            sums.toward[*i] += slope * miss;
            for (j, other) in slopes {
                sums.bend[i * self.numbers + j] += slope * other;
            }
        }
    }

    fn together<'a>(stretches: impl Iterator<Item = &'a Squares>) -> Option<Squares> {
        let mut out: Option<Squares> = None;
        for one in stretches {
            let Some(out) = &mut out else {
                out = Some(one.clone());
                continue;
            };
            for (to, from) in out.kinds.iter_mut().zip(&one.kinds) {
                to.games += from.games;
                to.squared += from.squared;
                to.toward.iter_mut().zip(&from.toward).for_each(|(to, from)| *to += from);
                to.bend.iter_mut().zip(&from.bend).for_each(|(to, from)| *to += from);
            }
        }
        out
    }
}

/// Where the numbers belong, by the games.
#[derive(Clone, Debug)]
pub struct Solved {
    /// How many steps each has to go from where it was when the games were priced.
    pub steps: Vec<f64>,
    /// How far each could still be off by, after the games.
    pub give: Vec<f64>,
}

/// How often every number on the wrong side is turned over without there being fewer of them.
const TRIES: usize = 5;
/// A pull this small, in steps, is rounding.
const SAME: f64 = 1e-9;

/// The steps the games of `stretches` ask for.
///
/// `gone` is how far each number already is from where it is taken to be right, and `room` how far
/// it may still go, down and up (never past where it is). One that would go further stops there, and the
/// others are solved for again with it held; one that is held and would now rather be inside is let go.
/// Which numbers end up held is found by turning over every one that is on the wrong side, and when
/// that stops getting closer, one at a time, which always ends.
pub fn solve(stretches: &[&Squares], gone: &[f64], room: &[(f64, f64)]) -> Option<Solved> {
    let all = Squares::together(stretches.iter().copied())?;
    let p = all.numbers;
    let (mut bend, mut toward) = (vec![0.0; p * p], vec![0.0; p]);
    let strays = strays(stretches, &all);
    for kind in all.kinds.iter().filter(|kind| kind.squared > 0.0) {
        let per = 1.0 / (kind.typical() * strays);
        bend.iter_mut().zip(&kind.bend).for_each(|(to, from)| *to += from * per);
        toward.iter_mut().zip(&kind.toward).for_each(|(to, from)| *to += from * per);
    }
    for i in 0..p {
        bend[i * p + i] += 1.0;
        toward[i] -= gone[i];
    }
    let mut held: Vec<Option<f64>> = vec![None; p];
    let (mut fewest, mut tries) = (p + 1, TRIES);
    loop {
        // a held number's equation says where it is, and the others' know it
        let (mut a, mut b) = (bend.clone(), toward.clone());
        for (i, at) in held.iter().enumerate().filter_map(|(i, held)| Some((i, (*held)?))) {
            for j in 0..p {
                b[j] -= bend[j * p + i] * at;
                (a[i * p + j], a[j * p + i]) = (0.0, 0.0);
            }
            a[i * p + i] = 1.0;
        }
        for (i, held) in held.iter().enumerate() {
            b[i] = held.unwrap_or(b[i]);
        }
        let root = cholesky(&a, p)?;
        let steps = substitute(&root, p, &b);
        // where a held number would go from its bound, in steps, were it alone let go
        let pull = |i: usize| {
            let row = &bend[i * p..(i + 1) * p];
            (toward[i] - row.iter().zip(&steps).map(|(bend, step)| bend * step).sum::<f64>()) / row[i]
        };
        let wrong = (0..p).filter(|&i| {
            let (down, up) = room[i];
            match held[i] {
                None => steps[i] < down || steps[i] > up,
                Some(at) => down < up && if at == down { pull(i) > SAME } else { pull(i) < -SAME },
            }
        });
        let mut wrong: Vec<usize> = wrong.collect();
        if wrong.is_empty() {
            let give = |i: usize| {
                let mut unit = vec![0.0; p];
                unit[i] = 1.0;
                if held[i].is_some() {
                    0.0
                } else {
                    substitute(&root, p, &unit)[i].sqrt()
                }
            };
            return Some(Solved { give: (0..p).map(give).collect(), steps });
        }
        if wrong.len() < fewest {
            (fewest, tries) = (wrong.len(), TRIES);
        } else if tries > 0 {
            tries -= 1;
        } else {
            wrong.drain(..wrong.len() - 1);
        }
        for i in wrong {
            held[i] = if held[i].is_some() { None } else { Some(steps[i].clamp(room[i].0, room[i].1)) };
        }
    }
}

/// How many games it takes to say what one would if each were its own: a player is priced morning
/// after morning on much the same facts, so his misses go together, and what looks like a hundred
/// thousand games is far fewer. Read off how much more the stretches disagree on which way a number
/// should go than games apart from each other would: the middle number's. While the numbers are far from
/// where they belong every stretch pulls the same way, which reads as disagreement too, so a first pass
/// goes less far than it could and the last one knows best.
fn strays(stretches: &[&Squares], all: &Squares) -> f64 {
    let mut found = Vec::new();
    for (k, kind) in all.kinds.iter().enumerate().filter(|(_, kind)| kind.squared > 0.0) {
        for i in 0..all.numbers {
            let expected = kind.typical() * kind.bend[i * all.numbers + i];
            if expected > 0.0 {
                found.push(stretches.iter().map(|one| one.kinds[k].toward[i].powi(2)).sum::<f64>() / expected);
            }
        }
    }
    found.sort_by(f64::total_cmp);
    found.get(found.len() / 2).copied().unwrap_or(1.0).max(1.0)
}

/// The lower root of a symmetric positive matrix; `None` when it is not one.
fn cholesky(a: &[f64], p: usize) -> Option<Vec<f64>> {
    let mut root = vec![0.0; p * p];
    for i in 0..p {
        for j in 0..=i {
            let known: f64 = (0..j).map(|k| root[i * p + k] * root[j * p + k]).sum();
            let left = a[i * p + j] - known;
            root[i * p + j] = if i == j {
                if left.is_nan() || left <= 0.0 {
                    return None;
                }
                left.sqrt()
            } else {
                left / root[j * p + j]
            };
        }
    }
    Some(root)
}

/// The `x` whose product with the matrix `root` is the root of is `b`.
fn substitute(root: &[f64], p: usize, b: &[f64]) -> Vec<f64> {
    let mut x = b.to_vec();
    for i in 0..p {
        let known: f64 = (0..i).map(|k| root[i * p + k] * x[k]).sum();
        x[i] = (x[i] - known) / root[i * p + i];
    }
    for i in (0..p).rev() {
        let known: f64 = (i + 1..p).map(|k| root[k * p + i] * x[k]).sum();
        x[i] = (x[i] - known) / root[i * p + i];
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREE: (f64, f64) = (f64::NEG_INFINITY, f64::INFINITY);

    /// Forty stretches of games that ask for the first number at 0.8 and the second at -0.5, give or
    /// take a little, priced with them at `at`; nothing hangs on the third.
    fn stretches(at: [f64; 3]) -> Vec<Squares> {
        let mut seed = 7u64;
        let mut luck = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5
        };
        let one = |_| {
            let mut sums = Squares::new(3, 1);
            for _ in 0..200 {
                let (x, y) = (1.0 + luck(), luck());
                sums.add(0, (0.8 - at[0]) * x + (-0.5 - at[1]) * y + luck(), &[(0, x), (1, y)]);
            }
            sums
        };
        (0..40).map(one).collect()
    }

    /// Where the numbers come to rest, asked again from there each time as a fit does.
    fn settled(room: [(f64, f64); 3]) -> ([f64; 3], Solved) {
        let mut at = [0.0; 3];
        loop {
            let left = std::array::from_fn::<_, 3, _>(|i| (room[i].0 - at[i], room[i].1 - at[i]));
            let found = solve(&stretches(at).iter().collect::<Vec<_>>(), &at, &left).unwrap();
            at.iter_mut().zip(&found.steps).for_each(|(at, step)| *at += step);
            if found.steps.iter().all(|step| step.abs() < 1e-6) {
                return (at, found);
            }
        }
    }

    #[test]
    fn the_games_move_a_number_as_far_as_they_know() {
        let (at, found) = settled([FREE; 3]);
        assert!((at[0] - 0.8).abs() < 0.02 && (at[1] + 0.5).abs() < 0.03, "{at:?}");
        // a number no game speaks of stays, as unsure as it was
        assert_eq!((at[2], found.give[2]), (0.0, 1.0));
        assert!(found.give[0] < 0.02 && found.give[1] < 0.03, "{found:?}");
        // and goes back to where it was taken to be right, if something moved it
        let back = solve(&stretches(at).iter().collect::<Vec<_>>(), &[at[0], at[1], 0.4], &[FREE; 3]).unwrap();
        assert_eq!(back.steps[2], -0.4);
    }

    #[test]
    fn a_number_stops_at_its_bound_and_the_others_make_up_for_it() {
        // held at 0.5, it leaves 0.3 of what hangs on it to the other, as far as the two go together
        let (at, found) = settled([(-0.5, 0.5), FREE, FREE]);
        assert_eq!((at[0], found.give[0]), (0.5, 0.0));
        assert!((at[1] + 0.5).abs() < 0.05 && at[1] != settled([FREE; 3]).0[1], "{at:?}");
    }

    #[test]
    fn a_number_held_too_soon_is_let_go_again() {
        // both would go too far, and with the second stopped the first belongs inside after all
        let mut one = Squares::new(2, 1);
        one.add(0, 1.0, &[(0, 1.0), (1, 1.0)]);
        let found = solve(&[&one], &[1.0, -3.0], &[(-1.0, 1.0); 2]).unwrap();
        assert!((found.steps[0] + 0.5).abs() < 1e-12 && found.steps[1] == 1.0, "{found:?}");
        assert!(found.give[0] > 0.0 && found.give[1] == 0.0, "{found:?}");
    }

    /// However many numbers there are and however they go together: no number inside its room is pulled
    /// anywhere, and none at a bound is pulled back inside.
    #[test]
    fn what_is_held_is_where_it_belongs() {
        let mut seed = 11u64;
        let mut luck = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5
        };
        for round in 0..200 {
            let p = 2 + round % 9;
            let mut one = Squares::new(p, 1);
            for _ in 0..p * 3 {
                let shared = 4.0 * luck();
                let slopes: Vec<(usize, f64)> = (0..p).map(|i| (i, shared + luck())).collect();
                one.add(0, 6.0 * luck(), &slopes);
            }
            let gone: Vec<f64> = (0..p).map(|_| 6.0 * luck()).collect();
            let room: Vec<(f64, f64)> = (0..p).map(|_| (luck() - 0.5, luck() + 0.5)).collect();
            let found = solve(&[&one], &gone, &room).unwrap();
            let per = 1.0 / (one.kinds[0].typical() * strays(&[&one], &one));
            for i in 0..p {
                let told: f64 = (0..p).map(|j| one.kinds[0].bend[i * p + j] * found.steps[j]).sum();
                let pull = (one.kinds[0].toward[i] - told) * per - gone[i] - found.steps[i];
                let (down, up) = room[i];
                let fine = match found.steps[i] {
                    at if at == down => pull < 1e-6,
                    at if at == up => pull > -1e-6,
                    at => (down..up).contains(&at) && pull.abs() < 1e-6,
                };
                assert!(fine, "round {round}: {i} at {} of {down}..{up} is pulled {pull}", found.steps[i]);
            }
        }
    }

    #[test]
    fn games_left_out_have_no_say() {
        let all = stretches([0.8, -0.5, 0.0]);
        let mut odd = Squares::new(3, 1);
        (0..2000).for_each(|_| odd.add(0, 1.0, &[(0, 1.0)]));
        let steps = |of: Vec<&Squares>| solve(&of, &[0.0; 3], &[FREE; 3]).unwrap().steps[0];
        assert!(steps(all.iter().collect()).abs() < 0.02);
        assert!(steps(all.iter().chain([&odd]).collect()) > 0.1);
        assert!(solve(&[], &[], &[]).is_none());
    }
}
