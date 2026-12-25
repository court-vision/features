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
//! - `report`: a replay's sums, and two of them compared.
//! - `picks`: the decisions the night's prices would have made, and how they turned out.
//! - `board`: the one list of comparisons every idea is judged on.
//! - `trial`: an idea from the list (`crate::experiments`), its values picked and put on the board.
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
use crate::contract::{run_on, weigh, weight_line};
use crate::load::StatusTable;
use crate::model::{BoxLine, Line};
use crate::opponent::{Night as Against, Opponents};
use crate::scorecard::{self, minutes_group, score, Average, Miss, Said, Score, ScoreRequest, Stood, Stored};
use crate::scorecard::{MINUTES, SEASONED};
use crate::snapshot::{build, build_reading, build_rows, Inputs, Row, Run as TimelineRun, StatLine, StoredLine};

pub mod board;
pub mod load;
pub mod picks;
pub mod report;
pub mod saved;
pub mod season;
pub mod trial;

pub use picks::Decided;
pub use season::{At, Season};

/// The days between the mornings scored on the rest of their season.
const EVERY: i64 = 7;
/// The games a player must have after a morning for what he did in them to be judged.
const ENOUGH_AFTER: i64 = 10;

/// What a replay runs on besides the facts.
#[derive(Clone, Debug)]
pub struct Settings {
    pub at: At,
    /// How many days after a morning the nights it is scored on are: 0 is its own.
    pub ahead: Vec<i64>,
    /// Whether a morning a week is scored on the rest of its season too, in the seasons that are over.
    pub rest: bool,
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
    /// The points again by the minutes each player had averaged, on the morning's own night alone.
    /// The scorecard's split is by the minutes a row says, and two models don't put the same players
    /// in one of those.
    #[serde(skip)]
    pub by_average: Vec<(&'static str, Miss)>,
    /// What its prices would have picked: on the morning's own night alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided: Option<Decided>,
}

/// One morning's rows scored on everything after it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Rest {
    pub season: String,
    pub as_of: NaiveDate,
    /// A game's, over the players with `ENOUGH_AFTER` games still to play as it turned out.
    pub points: Miss,
    pub minutes: Miss,
    /// The games he plays, over every player with `SEASONED` games behind him.
    pub games: Miss,
}

/// All that a replay says of one model.
#[derive(Clone, Debug, Default)]
pub struct Run {
    pub nights: Vec<Scored>,
    pub rest: Vec<Rest>,
}

impl Run {
    fn extend(&mut self, other: Run) {
        self.nights.extend(other.nights);
        self.rest.extend(other.rest);
    }
}

fn stored_line(minutes: f64, stats: &Line) -> StoredLine {
    StoredLine { min: minutes, stats: StatLine::from_line(stats) }
}

/// Who played on each night, and for whom.
#[derive(Default)]
pub(crate) struct Night {
    pub(crate) teams: HashSet<String>,
    pub(crate) had: HashMap<i64, StoredLine>,
}

/// A season's nights, and each player's average as the season goes: what the data platform's
/// `model_score` pipeline sends with the rows of a live night.
pub(crate) struct Nights {
    pub(crate) of: BTreeMap<NaiveDate, Night>,
}

impl Nights {
    pub(crate) fn of(season: &Season) -> Nights {
        let mut of: BTreeMap<NaiveDate, Night> = BTreeMap::new();
        for l in &season.lines {
            let night = of.entry(l.game_date).or_default();
            night.teams.insert(l.team.clone());
            night.had.insert(l.player_id, stored_line(l.minutes, &l.stats));
        }
        Nights { of }
    }
}

/// Each player's average over `lines`.
fn averages(lines: &[BoxLine]) -> HashMap<i64, Average> {
    let mut sums: HashMap<i64, (i64, f64, Line)> = HashMap::new();
    for l in lines {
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

/// A row as it would price `day` if its readers knew what that night does to a line (`opponent`).
fn on_the_night(raw: &mut Stored, day: NaiveDate, night: &Against) {
    let rates = |line: &StatLine| StatLine::from_line(&night.rates(&line.to_line()));
    raw.rates = rates(&raw.rates);
    if let Some(near) = &mut raw.near {
        near.rates = rates(&near.rates);
    }
    if let Some(run) = run_on(&raw.timeline, day) {
        raw.timeline = vec![TimelineRun(day, day, 1, run.3, night.minutes(run.4), run.5)];
    }
}

/// What is known of a morning whatever the model: the facts its rows are held to.
struct Facts<'a> {
    season: &'a Season,
    nights: &'a Nights,
    as_of: NaiveDate,
    before: HashMap<i64, Average>,
    /// Points under the settings' weights.
    weights: Line,
    /// Players by their average so far, the best first (`picks::places`).
    places: HashMap<i64, usize>,
    /// Each player's games from the morning on, when it is scored on the rest of its season.
    after: Option<HashMap<i64, Average>>,
}

impl<'a> Facts<'a> {
    fn of(season: &'a Season, nights: &'a Nights, as_of: NaiveDate, settings: &Settings) -> Result<Facts<'a>, String> {
        let weights = weight_line(&settings.weights).map_err(|refused| refused.reason)?;
        let before = averages(season.lines_before(as_of));
        let rest = settings.rest && season.over() && weekly(season, as_of);
        Ok(Facts {
            season,
            nights,
            as_of,
            places: picks::places(&before, &weights),
            before,
            weights,
            after: rest.then(|| averages(season.lines_from(as_of))),
        })
    }
}

/// One morning's rows scored on each of the nights `settings` asks for that the season has.
///
/// A player counts when the team his row names played that night, whether or not he did. On a night
/// further on, one who has changed teams by then is left out: his row priced other games. A team
/// has rows once it has a box score, so its first night is not scored, here or live.
fn score_morning(
    facts: &Facts,
    inputs: &Inputs,
    rows: &[Row],
    coeffs: &Coefficients,
    settings: &Settings,
) -> Result<Run, String> {
    let season = facts.season;
    let opponents = coeffs.opponent.as_ref().map(|o| Opponents::of(o, season.lines_before(facts.as_of), &season.games));
    let mut nights = Vec::new();
    for &days in &settings.ahead {
        let game_date = facts.as_of + Duration::days(days);
        let Some(night) = facts.nights.of.get(&game_date) else { continue };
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
                let had = night.had.get(&pid);
                let mut said = said(row, inputs.ages.get(&pid).copied(), facts.before.get(&pid), had);
                let against = opponents.as_ref().zip(row.raw.team.as_deref());
                if let Some(night) = against.and_then(|(of, team)| of.night(team, game_date)) {
                    on_the_night(&mut said.raw, game_date, &night);
                }
                said
            })
            .collect();
        if players.is_empty() {
            continue;
        }
        let request = ScoreRequest { as_of: facts.as_of, game_date, weights: settings.weights.clone(), players };
        let answer = score(&request).map_err(|refused| format!("{game_date}: {}", refused.reason))?;
        nights.push(Scored {
            season: season.label.clone(),
            as_of: facts.as_of,
            game_date,
            days_ahead: days,
            players: answer.players,
            played: answer.played,
            score: answer.score,
            by_average: if days == 0 { by_average(&answer.nights, &facts.before) } else { Vec::new() },
            decided: (days == 0).then(|| picks::decided(&answer.nights, &facts.places)),
        });
    }
    Ok(Run { nights, rest: rest_of(facts, rows).into_iter().collect() })
}

/// The points missed on a night, for the players who had averaged about the same minutes by then.
fn by_average(night: &[scorecard::Night], before: &HashMap<i64, Average>) -> Vec<(&'static str, Miss)> {
    let mut out: Vec<(&'static str, Miss)> = MINUTES.iter().map(|key| (*key, Miss::default())).collect();
    for p in night {
        let (Some(had), Some(average)) = (p.had_points, before.get(&p.player_id)) else { continue };
        let group = minutes_group(average.line.min);
        out.iter_mut().filter(|(key, _)| *key == group).for_each(|(_, miss)| miss.add(p.points, had));
    }
    out
}

/// A morning's rows held to the rest of its season: `None` when it is not one of those scored on it.
fn rest_of(facts: &Facts, rows: &[Row]) -> Option<Rest> {
    let after = facts.after.as_ref()?;
    let none = Miss::default();
    let season = facts.season.label.clone();
    let mut out = Rest { season, as_of: facts.as_of, points: none, minutes: none, games: none };
    for row in rows {
        let had = after.get(&row.player);
        if facts.before.get(&row.player).is_some_and(|b| b.games >= SEASONED) {
            out.games.add(row.raw.games, had.map_or(0.0, |a| a.games as f64));
        }
        if let Some(had) = had.filter(|a| a.games >= ENOUGH_AFTER) {
            let points = |line: &StoredLine| weigh(&line.stats.to_line(), &facts.weights);
            out.points.add(points(&row.line), points(&had.line));
            out.minutes.add(row.line.min, had.line.min);
        }
    }
    Some(out)
}

/// Whether a morning is the one of its week that is scored on the rest of its season.
fn weekly(season: &Season, day: NaiveDate) -> bool {
    season.first_day().is_some_and(|first| (day - first).num_days() % EVERY == 0)
}

/// The mornings whose score `settings` asks for: every day of the season with a night to score
/// that many days on, and one a week when the rest of the season is.
pub fn mornings(season: &Season, settings: &Settings) -> Vec<NaiveDate> {
    let nights: HashSet<NaiveDate> = season.lines.iter().map(|l| l.game_date).collect();
    let (Some(first), Some(last)) = (season.first_day(), season.last_day()) else { return Vec::new() };
    let days = first.iter_days().take_while(|day| *day <= last);
    let rest = settings.rest && season.over();
    days.filter(|day| {
        settings.ahead.iter().any(|ahead| nights.contains(&(*day + Duration::days(*ahead))))
            || rest && weekly(season, *day)
    })
    .collect()
}

/// Work done on `threads` threads, each taking the next item as it is free; answers in order.
pub(crate) fn in_parallel<T: Sync, R: Send>(items: &[T], threads: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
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
) -> Result<Vec<Run>, String> {
    let nights: Vec<Nights> = seasons.iter().map(Nights::of).collect();
    let work: Vec<(usize, NaiveDate)> = seasons
        .iter()
        .enumerate()
        .flat_map(|(i, season)| mornings(season, settings).into_iter().map(move |day| (i, day)))
        .collect();
    let done = in_parallel(&work, threads, |(i, day)| {
        // the facts of a morning are the same for every idea
        let facts = Facts::of(&seasons[*i], &nights[*i], *day, settings)?;
        let inputs = seasons[*i].morning(*day, settings.at, chances);
        coeffs
            .iter()
            .map(|c| score_morning(&facts, &inputs, &build_rows(&inputs, &build(&inputs, c), c), c, settings))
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
) -> Result<Vec<Run>, String> {
    let nights = Nights::of(season);
    let done = in_parallel(saved, threads, |morning| {
        let facts = Facts::of(season, &nights, morning.as_of, settings)?;
        coeffs
            .iter()
            .map(|c| score_morning(&facts, &morning.inputs, &morning.rows(c), c, settings))
            .collect::<Result<Vec<_>, String>>()
    });
    gather(done, coeffs.len())
}

fn gather(done: Vec<Result<Vec<Run>, String>>, runs: usize) -> Result<Vec<Run>, String> {
    let mut out: Vec<Run> = vec![Run::default(); runs];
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
pub(crate) mod tests {
    use super::*;
    use crate::coefficients::bundled;
    use crate::model::{BoxLine, Prior};
    use crate::opponent::Opponent;

    pub(crate) fn day(n: i64) -> NaiveDate {
        NaiveDate::from_ymd_opt(2025, 11, 1).unwrap() + Duration::days(n)
    }

    fn line(player_id: i64, team: &str, n: i64, minutes: f64, pts: f64) -> BoxLine {
        let stats = [pts, 8.0, 3.0, 1.0, 1.0, 2.0, 8.0, 16.0, 2.0, 5.0, 4.0, 5.0];
        BoxLine { player_id, team: team.into(), game_id: format!("g{n}"), game_date: day(n), minutes, stats }
    }

    /// Two teams that meet every other day; player 3 leaves SAS for OKC after three games.
    pub(crate) fn season_of(days: i64) -> Season {
        let mut lines = Vec::new();
        for n in (0..days).step_by(2) {
            lines.push(line(1, "SAS", n, 34.0, 26.0 + (n % 4) as f64));
            lines.push(line(2, "OKC", n, 33.0, 30.0));
            lines.push(line(3, if n < 6 { "SAS" } else { "OKC" }, n, 21.0, 9.0));
        }
        let games = (0..days).step_by(2).map(|n| (day(n), "SAS".into(), "OKC".into())).collect();
        let prior = |minutes, pts| Prior { minutes, games: Some(70.0), per_game: line(0, "", 0, 0.0, pts).stats };
        let priors = HashMap::from([(1, prior(33.0, 25.0)), (2, prior(34.0, 31.0)), (3, prior(18.0, 8.0))]);
        Season::new("2025-26".into(), lines, games, priors, None, HashMap::new(), HashMap::new(), Vec::new())
    }

    fn season() -> Season {
        season_of(20)
    }

    fn settings(ahead: &[i64]) -> Settings {
        Settings {
            at: At::Morning,
            ahead: ahead.to_vec(),
            rest: false,
            weights: BTreeMap::from([("pts".to_string(), 1.0)]),
        }
    }

    fn run(coeffs: &[Coefficients], settings: &Settings, threads: usize) -> Vec<Vec<Scored>> {
        let runs = replay(&[season()], coeffs, &StatusTable::default(), settings, threads).unwrap();
        runs.into_iter().map(|run| run.nights).collect()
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
        let before = averages(season().lines_before(day(4)));
        assert_eq!((before[&1].games, before[&1].line.stats.pts), (2, 27.0));
        assert!(averages(season().lines_before(day(0))).is_empty());
    }

    #[test]
    fn two_models_split_a_night_the_same_way() {
        let base = bundled().unwrap();
        // player 3 averages 21 minutes and was projected for 18: the more of that, the lower his line
        let mut idea = base.clone();
        idea.near_prior_games = Some(500.0);
        let runs = run(&[base, idea], &settings(&[0]), 2);
        let last = |nights: &[Scored]| nights.last().unwrap().clone();
        let (was, is) = (last(&runs[0]), last(&runs[1]));
        assert_ne!(was.score.minutes.said, is.score.minutes.said);
        for night in [&was, &is] {
            let of: Vec<_> = night.by_average.iter().map(|(key, points)| (*key, points.n)).collect();
            assert_eq!(of, [("30_up", 2), ("20_to_30", 1), ("10_to_20", 0), ("under_10", 0)]);
        }
        let said = |night: &Scored| night.score.groups.iter().find(|g| g.key == "20_to_30").unwrap().points.n;
        assert_ne!(said(&was), said(&is), "by the minutes said he is in one group, then the other");
        // ahead of a night there is no split
        assert!(run(&[bundled().unwrap()], &settings(&[4]), 2)[0].iter().all(|night| night.by_average.is_empty()));
    }

    #[test]
    fn a_night_is_scored_for_who_it_is_against() {
        let base = bundled().unwrap();
        let with = |opponent| Coefficients { opponent: Some(opponent), ..base.clone() };
        let home = with(Opponent { home: 0.1, ..Default::default() });
        let lopsided = with(Opponent { lopsided: 0.5, ..Default::default() });
        let runs = run(&[base.clone(), with(Opponent::default()), home, lopsided], &settings(&[0, 4]), 4);
        let told = |nights: &[Scored]| serde_json::to_string(nights).unwrap();
        assert_eq!(told(&runs[0]), told(&runs[1]), "nothing asked of it, nothing done");
        for (i, night) in runs[0].iter().enumerate() {
            let (home, lopsided) = (&runs[2][i].score, &runs[3][i].score);
            // SAS is always at home with player 1, and the other two are away from day 6 on
            assert_ne!(night.score.points.said, home.points.said);
            assert_eq!(night.score.minutes, home.minutes);
            assert_eq!(night.score.chance, lopsided.chance);
        }
        let minutes = |nights: &[Scored]| nights.iter().map(|n| n.score.minutes.said).collect::<Vec<_>>();
        assert_ne!(minutes(&runs[0]), minutes(&runs[3]));
    }

    #[test]
    fn a_season_that_is_over_is_scored_on_the_rest_of_it_once_a_week() {
        let season = season_of(40);
        let settings = Settings { rest: true, ..settings(&[0]) };
        // a night every other day from day 0 on: day 7 has none, and is priced for this
        assert_eq!(mornings(&season, &settings).iter().filter(|m| **m == day(7)).count(), 1);
        let base = bundled().unwrap();
        let rest = |season: Season| {
            replay(&[season], std::slice::from_ref(&base), &StatusTable::default(), &settings, 2)
                .unwrap()
                .remove(0)
                .rest
        };
        let found = rest(season.clone());
        assert_eq!(found.iter().map(|r| r.as_of).collect::<Vec<_>>(), [0, 7, 14, 21, 28, 35].map(day));
        // a week in, 16 games are ahead, and nobody has the five behind him to say how many he plays
        assert_eq!((found[1].points.n, found[1].games.n), (3, 0));
        assert!((found[1].points.had - (27.0 + 30.0 + 9.0)).abs() < 1e-9 && found[1].minutes.had == 34.0 + 33.0 + 21.0);
        // at the end two are left, too few to judge a game by, and all three players play both
        assert_eq!((found[5].points.n, found[5].games.n, found[5].games.had), (0, 3, 6.0));
        // one with games still to play says nothing yet
        let mut unfinished = season;
        unfinished.games.push((day(50), "SAS".into(), "OKC".into()));
        assert!(rest(unfinished).is_empty());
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
