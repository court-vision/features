//! Past seasons through the real engine: any morning priced again, with these weights or others,
//! and scored against what happened.
//!
//! It is how an idea for the model is tried. The mornings are built by the same code that builds
//! tonight's (`snapshot::build`), and scored by the same code that scores last night's
//! (`scorecard::score`), so what a replay says of an idea is what the Model page would have said
//! had it been live. An idea that is a weight is a changed coefficients file; one that is code is
//! a branch of this crate, run beside the one it left.
//!
//! - `season`: a past season as facts, and what of it was known on a morning.
//! - `saved`: a morning's inputs as they were stored (`nba.morning_inputs`): built again on the
//!   same coefficients they give the rows that were stored.
//! - `load`: both from Postgres.
//! - `report`: a replay's sums, and two of them compared, night by night.
//!
//! It runs as a program of its own (`src/bin/replay.rs`), on a copy of the tables, away from the
//! service that answers prices. Like the rest of the crate it knows nothing of fantasy: a stat's
//! worth in points is a weight it is given.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use chrono::{Duration, NaiveDate};
use serde::Serialize;

use crate::coefficients::Coefficients;
use crate::load::StatusTable;
use crate::model::Line;
use crate::scorecard::{score, Average, Said, Score, ScoreRequest, Stood, Stored};
use crate::snapshot::{build, build_reading, build_rows, Inputs, Row, StatLine, StoredLine};

pub mod load;
pub mod report;
pub mod saved;
pub mod season;

pub use season::{At, Season};

/// What a replay runs on besides the facts.
#[derive(Clone, Debug)]
pub struct Settings {
    pub at: At,
    /// How many days after a morning the nights it is scored on are: 0 is its own.
    pub ahead: Vec<i64>,
    /// What a stat is worth in points.
    pub weights: BTreeMap<String, f64>,
}

/// One night scored on one morning's rows.
#[derive(Clone, Debug, Serialize)]
pub struct Scored {
    pub season: String,
    pub as_of: NaiveDate,
    pub game_date: NaiveDate,
    pub days_ahead: i64,
    /// Every player whose team played, and how many of them did.
    pub players: usize,
    pub played: usize,
    pub score: Score,
}

fn stored_line(minutes: f64, stats: &Line) -> StoredLine {
    StoredLine { min: minutes, stats: StatLine::from_line(stats) }
}

/// Who played on each night, and for whom.
#[derive(Default)]
struct Night {
    teams: HashSet<String>,
    had: HashMap<i64, StoredLine>,
}

/// A season's nights, and each player's average as the season goes: what the data platform's
/// `model_score` pipeline sends with the rows of a live night.
struct Nights {
    of: BTreeMap<NaiveDate, Night>,
}

impl Nights {
    fn of(season: &Season) -> Nights {
        let mut of: BTreeMap<NaiveDate, Night> = BTreeMap::new();
        for l in &season.lines {
            let night = of.entry(l.game_date).or_default();
            night.teams.insert(l.team.clone());
            night.had.insert(l.player_id, stored_line(l.minutes, &l.stats));
        }
        Nights { of }
    }
}

/// Each player's average over the lines before `as_of`.
fn averages(season: &Season, as_of: NaiveDate) -> HashMap<i64, Average> {
    let mut sums: HashMap<i64, (i64, f64, Line)> = HashMap::new();
    for l in season.lines.iter().take_while(|l| l.game_date < as_of) {
        let (games, minutes, stats) = sums.entry(l.player_id).or_insert((0, 0.0, [0.0; 12]));
        *games += 1;
        *minutes += l.minutes;
        for (sum, stat) in stats.iter_mut().zip(&l.stats) {
            *sum += stat;
        }
    }
    sums.into_iter()
        .map(|(pid, (games, minutes, stats))| {
            let line = stored_line(minutes / games as f64, &stats.map(|sum| sum / games as f64));
            (pid, Average { games, line })
        })
        .collect()
}

fn said(row: &Row, age: Option<f64>, average: Option<&Average>, had: Option<&StoredLine>) -> Said {
    Said {
        player_id: row.player,
        line: row.line.clone(),
        raw: Stored {
            version: row.raw.version.clone(),
            rates: row.raw.rates,
            timeline: row.raw.timeline.clone(),
            near: row.raw.near.clone(),
            parts: Stood {
                games_played: i64::try_from(row.raw.parts.games_played).ok(),
                streak: Some(row.raw.parts.streak),
            },
        },
        age,
        average: average.cloned(),
        had: had.cloned(),
    }
}

/// One morning's rows scored on each of the nights `settings` asks for that the season has.
///
/// A player counts when the team his row names played that night, whether or not he did. On a night
/// further on, one who has changed teams by then is left out: his row priced other games. A team
/// has rows once it has a box score, so its first night is not scored, here or live.
fn score_morning(
    season: &Season,
    nights: &Nights,
    inputs: &Inputs,
    rows: &[Row],
    settings: &Settings,
) -> Result<Vec<Scored>, String> {
    let mut out = Vec::new();
    let mut before: Option<HashMap<i64, Average>> = None;
    for &days in &settings.ahead {
        let game_date = inputs.as_of + Duration::days(days);
        let Some(night) = nights.of.get(&game_date) else { continue };
        let before = before.get_or_insert_with(|| averages(season, inputs.as_of));
        let players: Vec<Said> = rows
            .iter()
            .filter(|row| {
                let Some(team) = &row.raw.team else { return false };
                let settled = game_date + Duration::days(1);
                let moved =
                    || days > 0 && season.team_on(row.player, settled, At::Morning).is_some_and(|now| now != team);
                night.teams.contains(team) && !moved()
            })
            .map(|row| {
                let pid = row.player;
                said(row, inputs.ages.get(&pid).copied(), before.get(&pid), night.had.get(&pid))
            })
            .collect();
        if players.is_empty() {
            continue;
        }
        let request = ScoreRequest { as_of: inputs.as_of, game_date, weights: settings.weights.clone(), players };
        let answer = score(&request).map_err(|refused| format!("{game_date}: {}", refused.reason))?;
        out.push(Scored {
            season: season.label.clone(),
            as_of: inputs.as_of,
            game_date,
            days_ahead: days,
            players: answer.players,
            played: answer.played,
            score: answer.score,
        });
    }
    Ok(out)
}

/// The mornings whose score `settings` asks for: every day of the season with a night to score
/// that many days on.
pub fn mornings(season: &Season, settings: &Settings) -> Vec<NaiveDate> {
    let nights: HashSet<NaiveDate> = season.lines.iter().map(|l| l.game_date).collect();
    let (Some(first), Some(last)) = (season.first_day(), season.last_day()) else { return Vec::new() };
    let days = first.iter_days().take_while(|day| *day <= last);
    days.filter(|day| settings.ahead.iter().any(|ahead| nights.contains(&(*day + Duration::days(*ahead))))).collect()
}

/// Work done on `threads` threads, each taking the next item as it is free; answers in order.
fn in_parallel<T: Sync, R: Send>(items: &[T], threads: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::with_capacity(items.len()));
    std::thread::scope(|scope| {
        for _ in 0..threads.clamp(1, items.len().max(1)) {
            scope.spawn(|| loop {
                let at = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(at) else { break };
                let result = work(item);
                done.lock().expect("no worker panics holding the list").push((at, result));
            });
        }
    });
    let mut done = done.into_inner().expect("the workers are done");
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, result)| result).collect()
}

/// Replay seasons from their facts, once for each of `coeffs`: each one's nights, by season and day.
pub fn replay(
    seasons: &[Season],
    coeffs: &[Coefficients],
    chances: &StatusTable,
    settings: &Settings,
    threads: usize,
) -> Result<Vec<Vec<Scored>>, String> {
    let nights: Vec<Nights> = seasons.iter().map(Nights::of).collect();
    let work: Vec<(usize, NaiveDate)> = seasons
        .iter()
        .enumerate()
        .flat_map(|(i, season)| mornings(season, settings).into_iter().map(move |day| (i, day)))
        .collect();
    let done = in_parallel(&work, threads, |(i, day)| {
        // the facts of a morning are the same for every idea
        let inputs = seasons[*i].morning(*day, settings.at, chances);
        coeffs
            .iter()
            .map(|c| {
                score_morning(&seasons[*i], &nights[*i], &inputs, &build_rows(&inputs, &build(&inputs, c), c), settings)
            })
            .collect::<Result<Vec<_>, String>>()
    });
    gather(done, coeffs.len())
}

/// Replay stored mornings of a season, on what each was built from (its notes included, as its
/// rows read them), once for each of `coeffs`.
pub fn replay_saved(
    season: &Season,
    saved: &[load::SavedMorning],
    coeffs: &[Coefficients],
    settings: &Settings,
    threads: usize,
) -> Result<Vec<Vec<Scored>>, String> {
    let nights = Nights::of(season);
    let done = in_parallel(saved, threads, |morning| {
        coeffs
            .iter()
            .map(|c| score_morning(season, &nights, &morning.inputs, &morning.rows(c), settings))
            .collect::<Result<Vec<_>, String>>()
    });
    gather(done, coeffs.len())
}

fn gather(done: Vec<Result<Vec<Vec<Scored>>, String>>, runs: usize) -> Result<Vec<Vec<Scored>>, String> {
    let mut out: Vec<Vec<Scored>> = vec![Vec::new(); runs];
    for morning in done {
        for (run, scored) in out.iter_mut().zip(morning?) {
            run.extend(scored);
        }
    }
    Ok(out)
}

/// A saved morning's rows on `coeffs`, its notes read as the stored rows read them.
pub fn rows_of(inputs: &Inputs, coeffs: &Coefficients, analyst: bool) -> Vec<Row> {
    build_rows(inputs, &build_reading(inputs, coeffs, analyst), coeffs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coefficients::bundled;
    use crate::model::{BoxLine, Prior};

    fn day(n: i64) -> NaiveDate {
        NaiveDate::from_ymd_opt(2025, 11, 1).unwrap() + Duration::days(n)
    }

    fn line(player_id: i64, team: &str, n: i64, minutes: f64, pts: f64) -> BoxLine {
        let stats = [pts, 8.0, 3.0, 1.0, 1.0, 2.0, 8.0, 16.0, 2.0, 5.0, 4.0, 5.0];
        BoxLine { player_id, team: team.into(), game_id: format!("g{n}"), game_date: day(n), minutes, stats }
    }

    /// Two teams that meet every other day; player 3 leaves SAS for OKC after three games.
    fn season() -> Season {
        let mut lines = Vec::new();
        for n in (0..20).step_by(2) {
            lines.push(line(1, "SAS", n, 34.0, 26.0 + (n % 4) as f64));
            lines.push(line(2, "OKC", n, 33.0, 30.0));
            lines.push(line(3, if n < 6 { "SAS" } else { "OKC" }, n, 20.0, 9.0));
        }
        let games = (0..20).step_by(2).map(|n| (day(n), "SAS".into(), "OKC".into())).collect();
        let prior = |minutes, pts| Prior { minutes, games: Some(70.0), per_game: line(0, "", 0, 0.0, pts).stats };
        let priors = HashMap::from([(1, prior(33.0, 25.0)), (2, prior(34.0, 31.0)), (3, prior(18.0, 8.0))]);
        Season::new("2025-26".into(), lines, games, priors, None, HashMap::new(), HashMap::new(), Vec::new())
    }

    fn settings(ahead: &[i64]) -> Settings {
        Settings { at: At::Morning, ahead: ahead.to_vec(), weights: BTreeMap::from([("pts".to_string(), 1.0)]) }
    }

    fn run(coeffs: &[Coefficients], settings: &Settings, threads: usize) -> Vec<Vec<Scored>> {
        replay(&[season()], coeffs, &StatusTable::default(), settings, threads).unwrap()
    }

    #[test]
    fn every_night_is_scored_once_for_each_idea() {
        let base = bundled().unwrap();
        let mut idea = base.clone();
        idea.near_rates_half_life = 1.0;
        let runs = run(&[base.clone(), idea], &settings(&[0]), 4);
        assert_eq!(runs.len(), 2);
        // from the second night on: nobody is priced before his team has a box score
        for nights in &runs {
            assert_eq!(
                nights.iter().map(|n| n.as_of).collect::<Vec<_>>(),
                (2..20).step_by(2).map(day).collect::<Vec<_>>()
            );
            assert!(nights.iter().all(|n| n.as_of == n.game_date && (n.players, n.played) == (3, 3)));
        }
        // the order the work was done in changes nothing
        let alone = run(&[base], &settings(&[0]), 1);
        assert_eq!(serde_json::to_string(&alone[0]).unwrap(), serde_json::to_string(&runs[0]).unwrap());
        // the season's average is of the games before the night, so there is none on the first
        let averages = averages(&season(), day(4));
        assert_eq!((averages[&1].games, averages[&1].line.stats.pts), (2, 27.0));
        assert!(super::averages(&season(), day(0)).is_empty());
    }

    #[test]
    fn a_night_further_on_leaves_out_who_has_changed_teams_since() {
        let nights = &run(&[bundled().unwrap()], &settings(&[0, 4]), 2)[0];
        let ahead = |n: i64| nights.iter().find(|s| s.as_of == day(n) && s.days_ahead == 4).unwrap();
        assert_eq!((ahead(8).game_date, ahead(8).players), (day(12), 3));
        assert_eq!((ahead(2).game_date, ahead(2).players), (day(6), 2));
        // his own night, he is counted: nothing had said it by the morning
        assert!(nights.iter().filter(|s| s.days_ahead == 0).all(|s| s.players == 3));
        // and no night past the last one is scored
        assert!(nights.iter().all(|s| s.game_date <= day(18)));
    }
}
