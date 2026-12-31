//! Every player's games ahead, priced from what the tables hold: what a question is answered from.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use chrono_tz::US::Eastern;

use crate::chance::{His, Named, Standing, NAMED};
use crate::coefficients::Coefficients;
use crate::facts::{Facts, Game, Player as Listed, TO_COME};
use crate::history::{in_order, Did, Form, Job, Past, Record};
use crate::model::{line, Espn, OPENING};
use crate::stats::{Kind, Line, N};

/// A game that isn't over so long after its day won't be played on it, and nobody waits for it.
const CALLED_OFF: Duration = Duration::days(2);

/// What he does when he plays, and how likely he is to on each day of his team's.
#[derive(Clone, Debug, PartialEq)]
pub struct Work {
    /// ESPN says that he is out: he has days, and no chance on the next ones.
    pub out: bool,
    /// His line for a game, by job: a hitter's one, or a pitcher's out of the bullpen and as a starter.
    pub lines: Vec<(Job, Line)>,
    /// The games he is expected to play on each, in the order of `lines`. A day with two games has both.
    pub days: Vec<(NaiveDate, [f64; 2])>,
    /// The same of all his games to come, or of the ones behind him when there are none: what he is as a player.
    pub usual: [f64; 2],
}

impl Work {
    /// What a day holds of him: a line for a game, and how many he is expected to play. None: no day of his team's.
    pub fn on(&self, day: NaiveDate) -> Option<(Line, f64)> {
        let i = self.days.binary_search_by_key(&day, |(day, _)| *day).ok()?;
        let chances = self.days[i].1;
        let all: f64 = chances.iter().sum();
        Some((self.mixed(if all > 0.0 { &chances } else { &self.usual }), all))
    }

    /// His line for a game he plays, when it isn't known which.
    pub fn typical(&self) -> Line {
        self.mixed(&self.usual)
    }

    fn mixed(&self, by: &[f64; 2]) -> Line {
        let all = by.iter().sum::<f64>().max(1e-12);
        let mut out = [0.0; N];
        for ((_, line), part) in self.lines.iter().zip(by) {
            out.iter_mut().zip(line).for_each(|(sum, n)| *sum += n * part / all);
        }
        out
    }

    /// The share of his team's games he is expected to play.
    pub fn share(&self, games: usize) -> f64 {
        self.days.iter().flat_map(|(_, by)| by).sum::<f64>() / games.max(1) as f64
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    /// His first.
    pub position: String,
    pub team: String,
    /// By `Kind`: one who hits and pitches has both.
    pub work: [Option<Work>; 2],
}

/// What the tables come to, before it has a version.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Built {
    pub season: i16,
    /// The first lineup day with a game still to be played.
    pub as_of: NaiveDate,
    /// The days of each team's games to come, each once.
    pub nights: BTreeMap<String, Vec<NaiveDate>>,
    /// How many games those are.
    pub games: BTreeMap<String, usize>,
    pub players: HashMap<i64, Player>,
}

/// A player's part in his team's games to come, before the others' is known.
struct Part<'a> {
    him: &'a Listed,
    kind: Kind,
    out: bool,
    lines: Vec<(Job, Line)>,
    /// By game, in the order of `lines`.
    chances: Vec<[f64; 2]>,
    /// What he did before, for one with nothing ahead.
    before: [f64; 2],
}

/// Everybody's games to come as of `now`. None: the tables hold no season yet.
pub fn build(facts: &Facts, now: DateTime<Utc>, c: &Coefficients) -> Option<Built> {
    let season = facts.games.iter().map(|g| g.season).max()?;
    let today = now.with_timezone(&Eastern).date_naive();
    let past = Past::of(facts);
    let mut to_come: Vec<&Game> = facts
        .games
        .iter()
        .filter(|g| g.season == season && TO_COME.contains(&g.status) && g.day + CALLED_OFF > today)
        .collect();
    in_order(&mut to_come);
    let mut ahead: BTreeMap<&str, Vec<&Game>> = BTreeMap::new();
    for game in &to_come {
        for team in [&game.home_team, &game.away_team] {
            ahead.entry(team).or_default().push(game);
        }
    }
    let last_day = facts.games.iter().filter(|g| g.season == season).map(|g| g.day).max()?;
    let as_of = to_come.first().map_or(last_day + Duration::days(1), |game| game.day);
    let said = |status: &str| {
        let words = facts.starters.iter().filter(|word| word.status.as_deref() == Some(status));
        words.map(|word| (word.game_id, word.player_id)).collect()
    };
    let known = Known {
        espn: Kind::ALL.map(|kind| Espn::all(&facts.projections, kind)),
        named: said("PROBABLE"),
        scratched: said("NOTSTARTING"),
        past,
        season,
        as_of,
        c,
    };
    let mut teams: BTreeMap<&str, Vec<&Listed>> = BTreeMap::new();
    for player in &facts.players {
        if let Some(team) = player.team.as_deref() {
            teams.entry(team).or_default().push(player);
        }
    }
    let mut players: HashMap<i64, Player> = HashMap::new();
    for (team, his) in &teams {
        let games = ahead.get(team).map_or(&[][..], Vec::as_slice);
        for part in known.team(team, his, games) {
            let work = part.over(games);
            let Listed { id, position, .. } = part.him;
            let new = || Player { position: position.clone(), team: team.to_string(), work: [None, None] };
            players.entry(*id).or_insert_with(new).work[part.kind as usize] = Some(work);
        }
    }
    let days = |games: &[&Game]| {
        let mut days: Vec<NaiveDate> = games.iter().map(|g| g.day).collect();
        days.dedup();
        days
    };
    Some(Built {
        season,
        as_of,
        nights: ahead.iter().map(|(team, games)| (team.to_string(), days(games))).collect(),
        games: ahead.iter().map(|(team, games)| (team.to_string(), games.len())).collect(),
        players,
    })
}

/// What everybody's prices are worked out from.
struct Known<'a> {
    /// By `Kind`.
    espn: [HashMap<i64, Espn>; 2],
    /// A game and who ESPN says starts it, and who it had said does and no longer.
    named: HashSet<(i64, i64)>,
    scratched: HashSet<(i64, i64)>,
    past: Past<'a>,
    season: i16,
    as_of: NaiveDate,
    c: &'a Coefficients,
}

impl Known<'_> {
    /// A team's players over its games to come.
    fn team<'p>(&self, team: &str, his: &[&'p Listed], games: &[&Game]) -> Vec<Part<'p>> {
        let named: Vec<Named> = games
            .iter()
            .map(|game| {
                let him = his.iter().find(|player| self.named.contains(&(game.id, player.id)));
                him.map_or(Named::Nobody, |player| Named::Him(player.id))
            })
            .collect();
        let mut parts: Vec<Part> = Vec::new();
        for him in his {
            parts.extend(him.kinds().filter_map(|kind| self.part(him, kind, team, games, &named)));
        }
        // one starts each game: where more than one is expected to, each is as much less likely
        for (k, named) in named.iter().enumerate() {
            let starts = |part: &Part| if part.kind == Kind::Pitcher { part.chances[k][1] } else { 0.0 };
            let is_named = |part: &Part| *named == Named::Him(part.him.id);
            let left = if *named == Named::Nobody { 1.0 } else { 1.0 - NAMED };
            let others: f64 = parts.iter().filter(|part| !is_named(part)).map(starts).sum();
            if others > left {
                for part in parts.iter_mut().filter(|part| part.kind == Kind::Pitcher) {
                    if *named != Named::Him(part.him.id) {
                        part.chances[k][1] *= left / others;
                    }
                }
            }
        }
        parts
    }

    /// None for one nothing is known of: he hasn't played this season, and ESPN expects nothing of him.
    fn part<'p>(&self, him: &'p Listed, kind: Kind, team: &str, games: &[&Game], named: &[Named]) -> Option<Part<'p>> {
        let his = self.past.did.get(&(him.id, kind)).map_or(&[][..], Vec::as_slice);
        let espn = self.espn[kind as usize].get(&him.id);
        if espn.is_none() && his.last().is_none_or(|one| one.season < self.season) {
            return None;
        }
        let (mut form, mut then) = (Form::default(), Form::default());
        for (day, did) in self.past.season(self.season, his, team) {
            form.step(day, did.map(|did| (Job::of(kind, did.line), did.line)));
            if did.is_some() {
                then = form.clone();
            }
        }
        let record = record(&self.past, kind, his).on(self.as_of);
        let level = self.past.levels.on(self.season, kind);
        let share = |job: Job| espn.map_or(0.0, |e| (e.games(job) / games.len().max(1) as f64).min(1.0));
        let standing = Standing::of(him.injury_status.as_deref());
        let gone = self.past.played.get(team).and_then(|seasons| seasons.get(&self.season)).map_or(0, Vec::len);
        let one = His { form: &form, then: &then, standing, begun: gone > 0, espn: Job::ALL.map(share) };
        let days: Vec<NaiveDate> = games.iter().map(|game| game.day).collect();
        let chances: Vec<[f64; 2]> = match kind {
            Kind::Hitter => one.plays(Job::Hit, &days, &self.c.chances.hit).into_iter().map(|c| [c, 0.0]).collect(),
            Kind::Pitcher => {
                let relieves = one.plays(Job::Relieve, &days, &self.c.chances.relieve);
                let starts = one.starts(him.id, &days, named, &self.c.chances);
                let both = relieves.into_iter().zip(starts).enumerate();
                both.map(|(k, (relieves, starts))| {
                    let scratched = self.scratched.contains(&(games[k].id, him.id));
                    let starts = if scratched { 0.0 } else { starts };
                    // who starts it doesn't come in later
                    [relieves * (1.0 - starts), starts]
                })
                .collect()
            }
        };
        let jobs = Job::ALL.into_iter().filter(|job| job.kind() == kind);
        let lines = jobs.clone().map(|job| (job, line(job, gone < OPENING, &record, espn, &level, self.c))).collect();
        // over the longest of the lives, so that one who has done nothing lately still is what he was
        let past = record[record.len() - 1];
        let mut before = [0.0; 2];
        jobs.zip(&mut before).for_each(|(job, n)| *n = past.games(job) + espn.map_or(0.0, |e| e.games(job)));
        Some(Part { him, kind, out: standing == Standing::Out, lines, chances, before })
    }
}

impl Part<'_> {
    fn over(&self, games: &[&Game]) -> Work {
        let mut days: Vec<(NaiveDate, [f64; 2])> = Vec::new();
        let mut usual = [0.0; 2];
        for (game, chances) in games.iter().zip(&self.chances) {
            if days.last().is_none_or(|(day, _)| *day != game.day) {
                days.push((game.day, [0.0; 2]));
            }
            let (_, on) = days.last_mut().expect("it was put there above");
            for i in 0..2 {
                on[i] += chances[i];
                usual[i] += chances[i];
            }
        }
        if usual.iter().sum::<f64>() <= 0.0 {
            usual = self.before;
        }
        Work { out: self.out, lines: self.lines.clone(), days, usual }
    }
}

/// All he has done, season on season.
fn record(past: &Past, kind: Kind, his: &[Did]) -> Record {
    let mut record = Record::default();
    let mut level: Option<(i16, Line)> = None;
    for one in his {
        let level = match level {
            Some((season, level)) if season == one.season => level,
            _ => level.insert((one.season, past.levels.on(one.season, kind))).1,
        };
        record.take(one.day, kind, one.line, &level);
    }
    record
}
