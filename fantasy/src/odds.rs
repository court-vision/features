//! The rest of the season played many times: playoff, title and seed odds, projected wins, and a
//! matchup's win chance (the backend's `league_projection.simulate` and `win_chance`).
//!
//! Each roster's projection carries a season-long error (`TEAM_SD`) and each matchup its own noise,
//! whose spread grows with the points still to score (`WEEK_SD` of a typical week for a typical
//! week). The final records seed the playoff field, ties broken by points for, and the bracket is
//! played over the league's playoff matchups with the same noise, re-paired by seed each round when
//! the league reseeds. Divisions aren't modeled: the league is one table. The constants are the
//! prototype's, not yet calibrated against this season's results.
//!
//! The runs draw a fixed number of numbers in a fixed order whatever the means are, so a move tested
//! with the same seed changes the odds by what it changes, not by moving the dice. They are not
//! numpy's draws: the same league gives odds within the runs' own noise of the Python's.

use std::collections::HashMap;

/// A full week's score varies by this share of a typical week (sd), the matchup's noise.
pub const WEEK_SD: f64 = 0.08;
/// A roster's projection is off by this share for the whole season (sd), shared by all its weeks.
pub const TEAM_SD: f64 = 0.03;

/// xoshiro256** seeded through splitmix64, with normals by Marsaglia's polar method.
pub struct Rng {
    s: [u64; 4],
    spare: Option<f64>,
}

impl Rng {
    pub fn new(seed: u64) -> Rng {
        let mut x = seed;
        let mut next = || {
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        Rng { s: [next(), next(), next(), next()], spare: None }
    }

    fn next_u64(&mut self) -> u64 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    /// Uniform on [0, 1).
    fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// A standard normal.
    pub fn normal(&mut self) -> f64 {
        if let Some(z) = self.spare.take() {
            return z;
        }
        loop {
            let u = 2.0 * self.uniform() - 1.0;
            let v = 2.0 * self.uniform() - 1.0;
            let s = u * u + v * v;
            if s > 0.0 && s < 1.0 {
                let m = (-2.0 * s.ln() / s).sqrt();
                self.spare = Some(v * m);
                return u * m;
            }
        }
    }
}

/// The error function (Abramowitz and Stegun 7.1.26, within 1.5e-7: odds are shown to 3 places).
pub fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let poly =
        t * (0.254_829_592 + t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let y = 1.0 - poly * (-x * x).exp();
    if x >= 0.0 {
        y
    } else {
        -y
    }
}

/// The spread of a score still to come: `WEEK_SD` of a typical week for a typical week's points,
/// growing with the square root of the points left.
pub fn score_sd(mean: f64, typical_week: f64) -> f64 {
    if mean <= 0.0 || typical_week <= 0.0 {
        return 0.0;
    }
    WEEK_SD * (mean * typical_week).sqrt()
}

/// The chance one side outscores the other: normal over both sides' noise and season-long errors.
pub fn win_chance(my_base: f64, my_mean: f64, their_base: f64, their_mean: f64, typical_week: f64) -> f64 {
    let diff = (my_base + my_mean) - (their_base + their_mean);
    let var = score_sd(my_mean, typical_week).powi(2)
        + score_sd(their_mean, typical_week).powi(2)
        + (TEAM_SD * my_mean).powi(2)
        + (TEAM_SD * their_mean).powi(2);
    if var <= 0.0 {
        return if diff > 0.0 {
            1.0
        } else if diff < 0.0 {
            0.0
        } else {
            0.5
        };
    }
    0.5 * (1.0 + erf(diff / (2.0 * var).sqrt()))
}

/// Seeds in bracket order for a field of `size` (a power of two): 1 meets `size`, and the top two
/// can only meet in the final. [1, 8, 4, 5, 2, 7, 3, 6] for 8.
pub fn bracket_order(size: usize) -> Vec<usize> {
    let mut order = vec![1];
    while order.len() < size {
        let n = order.len() * 2;
        order = order.iter().flat_map(|&s| [s, n + 1 - s]).collect();
    }
    order
}

pub fn playoff_rounds(playoff_teams: i64) -> usize {
    if playoff_teams > 1 {
        (playoff_teams as f64).log2().ceil() as usize
    } else {
        0
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Odds {
    pub playoffs: HashMap<i64, f64>,
    pub title: HashMap<i64, f64>,
    pub wins: HashMap<i64, f64>,
    pub seeds: HashMap<i64, Vec<f64>>,
    pub runs: usize,
}

/// A team's record going in: wins (a tie half) and points for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Record {
    pub wins: f64,
    pub points_for: f64,
}

/// What `simulate` plays.
pub struct Season<'a> {
    pub team_ids: &'a [i64],
    pub records: &'a HashMap<i64, Record>,
    /// (matchup, home, away) left in the regular season.
    pub games: &'a [(i64, i64, i64)],
    /// (team, matchup) -> points already scored.
    pub base: &'a HashMap<(i64, i64), f64>,
    /// (team, matchup) -> points still to come.
    pub mean: &'a HashMap<(i64, i64), f64>,
    pub playoff_matchups: &'a [i64],
    pub playoff_teams: i64,
    pub typical_week: f64,
    pub reseed: bool,
}

/// One side of a game left: its team's index, the points it has, the points to come and their spread.
struct Side {
    team: usize,
    base: f64,
    mean: f64,
    sd: f64,
}

struct Game {
    home: Side,
    away: Side,
}

/// Play the rest of the season `runs` times (see the module docstring).
pub fn simulate(season: &Season, runs: usize, seed: u64) -> Odds {
    let ids = season.team_ids;
    let n = ids.len();
    let mut odds = Odds { runs, ..Odds::default() };
    if n == 0 {
        return odds;
    }
    let idx: HashMap<i64, usize> = ids.iter().enumerate().map(|(i, &t)| (t, i)).collect();
    let record = |t: i64| season.records.get(&t).copied().unwrap_or(Record { wins: 0.0, points_for: 0.0 });
    let games: Vec<Game> = season
        .games
        .iter()
        .filter(|(_, h, a)| idx.contains_key(h) && idx.contains_key(a))
        .map(|&(m, h, a)| {
            let mh = season.mean.get(&(h, m)).copied().unwrap_or(0.0);
            let ma = season.mean.get(&(a, m)).copied().unwrap_or(0.0);
            Game {
                home: Side {
                    team: idx[&h],
                    base: season.base.get(&(h, m)).copied().unwrap_or(0.0),
                    mean: mh,
                    sd: score_sd(mh, season.typical_week),
                },
                away: Side {
                    team: idx[&a],
                    base: season.base.get(&(a, m)).copied().unwrap_or(0.0),
                    mean: ma,
                    sd: score_sd(ma, season.typical_week),
                },
            }
        })
        .collect();
    let field = season.playoff_teams.max(0).min(n as i64) as usize;
    let rounds = playoff_rounds(field as i64);
    let bracket = rounds > 0 && season.playoff_matchups.len() >= rounds;
    let size = if bracket { 1usize << rounds } else { 0 };
    let order_of_bracket = bracket_order(size.max(1));
    let round_means: Vec<Vec<f64>> = if bracket {
        season.playoff_matchups[..rounds]
            .iter()
            .map(|&m| ids.iter().map(|&t| season.mean.get(&(t, m)).copied().unwrap_or(0.0)).collect())
            .collect()
    } else {
        Vec::new()
    };

    let mut rng = Rng::new(seed);
    let mut wins_sum = vec![0.0; n];
    let mut seed_count = vec![vec![0usize; n]; n];
    let mut playoff_count = vec![0usize; n];
    let mut title_count = vec![0usize; n];
    let start: Vec<Record> = ids.iter().map(|&t| record(t)).collect();
    let mut factor = vec![0.0; n];
    let mut wins = vec![0.0; n];
    let mut pf = vec![0.0; n];
    let mut order: Vec<usize> = (0..n).collect();
    let mut seed_of = vec![0usize; n];
    for _ in 0..runs {
        for (i, f) in factor.iter_mut().enumerate() {
            *f = 1.0 + TEAM_SD * rng.normal();
            wins[i] = start[i].wins;
            pf[i] = start[i].points_for;
        }
        for g in &games {
            let (h, a) = (g.home.team, g.away.team);
            // drawn for every side, a zero mean too (its spread is 0), so a move that empties a
            // side's week leaves every later draw where it was
            let sh = g.home.base + g.home.mean * factor[h] + rng.normal() * g.home.sd;
            let sa = g.away.base + g.away.mean * factor[a] + rng.normal() * g.away.sd;
            if sh > sa {
                wins[h] += 1.0;
            } else if sa > sh {
                wins[a] += 1.0;
            } else {
                wins[h] += 0.5;
                wins[a] += 0.5;
            }
            pf[h] += sh;
            pf[a] += sa;
        }
        // seeds: by record, ties broken by points for, then by order
        for (k, o) in order.iter_mut().enumerate() {
            *o = k;
        }
        order.sort_by(|&x, &y| {
            wins[y]
                .partial_cmp(&wins[x])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(pf[y].partial_cmp(&pf[x]).unwrap_or(std::cmp::Ordering::Equal))
                .then(x.cmp(&y))
        });
        for (k, &i) in order.iter().enumerate() {
            seed_of[i] = k;
            seed_count[i][k] += 1;
            if k < field {
                playoff_count[i] += 1;
            }
            wins_sum[i] += wins[i];
        }
        if !bracket {
            continue;
        }
        let mut slots: Vec<Option<usize>> =
            order_of_bracket.iter().map(|&s| if s <= field { Some(order[s - 1]) } else { None }).collect();
        for mu in round_means.iter() {
            let mut next = Vec::with_capacity(slots.len() / 2);
            for pair in slots.chunks(2) {
                let (a, b) = (pair[0], pair[1]);
                let score = |s: Option<usize>, z: f64| match s {
                    Some(i) => {
                        let x = mu[i] * factor[i];
                        x + z * WEEK_SD * (x.max(0.0) * season.typical_week).sqrt()
                    }
                    None => -1.0,
                };
                let (za, zb) = (rng.normal(), rng.normal());
                let (sa, sb) = (score(a, za), score(b, zb));
                next.push(match (a, b) {
                    (_, None) => a,
                    (None, _) => b,
                    _ => {
                        if sa >= sb {
                            a
                        } else {
                            b
                        }
                    }
                });
            }
            slots = next;
            if season.reseed && slots.len() > 2 {
                let mut by_seed = slots.clone();
                by_seed.sort_by_key(|s| s.map_or(n, |i| seed_of[i]));
                slots = bracket_order(by_seed.len()).iter().map(|&s| by_seed[s - 1]).collect();
            }
        }
        if let Some(Some(champ)) = slots.first() {
            title_count[*champ] += 1;
        }
    }
    let runs_f = runs.max(1) as f64;
    for (i, &t) in ids.iter().enumerate() {
        odds.wins.insert(t, wins_sum[i] / runs_f);
        odds.seeds.insert(t, seed_count[i].iter().map(|&c| c as f64 / runs_f).collect());
        odds.playoffs.insert(t, if field > 0 { playoff_count[i] as f64 / runs_f } else { 0.0 });
        let title = if bracket {
            title_count[i] as f64 / runs_f
        } else if field == 1 {
            odds.playoffs[&t]
        } else {
            0.0
        };
        odds.title.insert(t, title);
    }
    odds
}
