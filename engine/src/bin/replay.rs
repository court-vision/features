//! Past seasons through the pricing engine, from the command line (`engine::replay`).
//!
//!     export DATABASE_URL=postgresql://localhost/cv_replay     # a copy: scripts/pull_replay_db.py in data-platform
//!     replay seasons 2019-20..2025-26 --preseason C.json --weights W.json
//!     replay seasons 2023-24..2025-26 ... --set minutes.half_life=2.5,4 --set minutes.near_slope=0.12
//!     replay seasons 2023-24..2025-26 ... --out idea.jsonl --against main.jsonl
//!     replay try 2019-20..2026-27 --idea shorter-memory ...    # an idea from experiments/ideas.json, on the scoreboard
//!     replay fit 2019-20..2026-27 --preseason C.json --weights W.json   # the numbers fitted again, and the gate
//!     replay preseason --preseason C.json --weights W.json --out C.json   # the preseason projection's numbers fitted again
//!     replay saved 2026-27                                     # every saved morning built again, and compared
//!     replay saved 2026-27 --weights W.json --set ...          # and scored, on what was really known
//!
//! See `USAGE` for every option.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::process::ExitCode;
use std::time::Instant;

use engine::coefficients::Coefficients;
use engine::contract::weight_line;
use engine::experiments::{self, set, with, Figure, GroupMark, Idea, Mark, Tried, When};
use engine::fit::{preseason, refit, Refit};
use engine::load::{adopted_table, StatusTable, Weights};
use engine::preseason::CoefficientsDoc;
use engine::replay::board::Replayed;
use engine::replay::report::{by_days_ahead, compare, total, Compared, Night, Reads, MEASURES};
use engine::replay::trial::{tried, Base};
use engine::replay::{load, replay, replay_saved, At, Run, Scored, Season, Settings};
use serde_json::Value;
use tokio_postgres::{Client, NoTls};

const USAGE: &str = "\
replay seasons FIRST[..LAST] [options]   price every morning of past seasons again, and score them
replay try FIRST..LAST [options]         try the ideas of experiments/ideas.json: each one's values are
                                         picked and the best put on the scoreboard, a season always
                                         on the values the others pick
replay fit FIRST..LAST [options]         fit the model's numbers again (engine::fit), each season
                                         scored on the ones the others ask for
replay preseason [options]               fit the preseason projection's numbers again (engine::fit::preseason)
                                         on every season's totals, once a year: --preseason is the file
                                         in use, --out the new one, --weights what the scores count
replay saved SEASON [options]            build each saved morning again and compare it with the rows
                                         that were stored; with --weights, score them too

  DATABASE_URL            a database with the tables a replay reads
  --weights FILE          what a stat is worth in points: {\"pts\": 1, \"reb\": 1, ...}
  --preseason FILE        the data platform's static/cv_projection_coefficients.json: a past season's
                          preseason projection is made again on it
  --coefficients FILE     the model's coefficients (default: the ones this build carries), or
                          `adopted`: the ones in force in the database (nba.model_versions)
  --set PATH=V[,V...]     an idea: a coefficient changed, such as minutes.half_life=2.5. Several values,
                          or several --set, run every combination, each held to the unchanged model
  --at morning|evening    the injury report known: the evening before's (default), or the day's own
  --chances fitted|hand   the chance behind each injury status: the newest adopted table (default),
                          or the ones set by hand
  --ahead 0,7,28          days from the morning to the night it is scored on (default 0)
  --against FILE          hold the unchanged model of this run to an earlier run's --out
  --out FILE              write each night's sums of the unchanged model, a JSON line each; of a fit,
                          the coefficients it comes to
  --threads N             default: every core
 try:
  --idea ID               the idea to try, one or several (default: every one that can be)
  --ideas FILE            a list like experiments/ideas.json (default: the one this build carries)
  --log FILE              add each run to a log: experiments/log.jsonl, when the run is one to keep";

#[derive(Clone, Copy, PartialEq, Eq)]
enum What {
    Seasons,
    Saved,
    Try,
    Fit,
    Preseason,
}

struct Args {
    what: What,
    seasons: Vec<String>,
    options: BTreeMap<String, Vec<String>>,
}

impl Args {
    fn read(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
        let what = match args.next().as_deref() {
            Some("seasons") => What::Seasons,
            Some("saved") => What::Saved,
            Some("try") => What::Try,
            Some("fit") => What::Fit,
            Some("preseason") => What::Preseason,
            _ => return Err(USAGE.into()),
        };
        // the preseason projection's numbers are fitted on every season there is
        let seasons = if what == What::Preseason { Vec::new() } else { seasons(&args.next().ok_or(USAGE)?)? };
        let mut options: BTreeMap<String, Vec<String>> = BTreeMap::new();
        while let Some(name) = args.next() {
            let known = [
                "--weights",
                "--preseason",
                "--coefficients",
                "--set",
                "--at",
                "--chances",
                "--ahead",
                "--against",
                "--out",
                "--threads",
                "--idea",
                "--ideas",
                "--log",
            ];
            if !known.contains(&name.as_str()) {
                return Err(format!("no option {name}\n\n{USAGE}"));
            }
            let value = args.next().ok_or_else(|| format!("{name} takes a value"))?;
            options.entry(name).or_default().push(value);
        }
        Ok(Args { what, seasons, options })
    }

    fn all(&self, name: &str) -> &[String] {
        self.options.get(name).map_or(&[], Vec::as_slice)
    }

    fn one(&self, name: &str) -> Option<&str> {
        self.options.get(name).and_then(|values| values.last()).map(String::as_str)
    }
}

/// `2023-24`, or `2019-20..2025-26` for every season from one to the other.
fn seasons(named: &str) -> Result<Vec<String>, String> {
    let start = |label: &str| {
        let year: i32 = label.get(..4).and_then(|y| y.parse().ok()).ok_or_else(|| format!("not a season: {label}"))?;
        let whole = format!("{year}-{:02}", (year + 1) % 100);
        if whole == label {
            Ok(year)
        } else {
            Err(format!("not a season: {label} ({whole}?)"))
        }
    };
    let (first, last) = named.split_once("..").unwrap_or((named, named));
    let (first, last) = (start(first)?, start(last)?);
    if first > last {
        return Err(format!("{named}: the last season is before the first"));
    }
    Ok((first..=last).map(|year| format!("{year}-{:02}", (year + 1) % 100)).collect())
}

fn json(path: &str) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))
}

/// The unchanged model first, by the version its rows are stored under, then every combination of the
/// values `--set` names.
fn ideas(model: &Weights, sets: &[String]) -> Result<Vec<(String, Coefficients)>, String> {
    let unchanged = (String::new(), model.read.clone());
    if sets.is_empty() {
        return Ok(vec![unchanged]);
    }
    let mut found = vec![(String::new(), model.doc.clone())];
    for named in sets {
        let (path, values) = named.split_once('=').ok_or_else(|| format!("--set {named}: PATH=VALUE"))?;
        let mut next = Vec::new();
        for value in values.split(',') {
            let number: f64 = value.trim().parse().map_err(|_| format!("--set {named}: {value} is not a number"))?;
            for (label, doc) in &found {
                let mut changed = doc.clone();
                set(&mut changed, path, number).map_err(|why| format!("--set {why}"))?;
                next.push((format!("{label} {path}={value}").trim().to_string(), changed));
            }
        }
        found = next;
    }
    let changed = found.into_iter().map(|(label, doc)| Ok((label, Coefficients::from_json(&doc)?)));
    std::iter::once(Ok(unchanged)).chain(changed).collect()
}

#[expect(clippy::disallowed_methods, reason = "a tool run by hand, on a copy of the database")]
async fn connect() -> Result<Client, String> {
    let url = std::env::var("DATABASE_URL").map_err(|_| format!("DATABASE_URL is not set\n\n{USAGE}"))?;
    let (client, connection) = tokio_postgres::connect(&url, NoTls).await.map_err(|e| format!("database: {e}"))?;
    tokio::spawn(connection);
    Ok(client)
}

fn nights(scored: &[Scored]) -> Vec<Night> {
    scored.iter().map(Night::from).collect()
}

fn distance(days_ahead: i64) -> String {
    match days_ahead {
        0 => "the morning's own night".into(),
        1 => "1 day ahead".into(),
        days => format!("{days} days ahead"),
    }
}

/// How one run did, each distance alone: a line a season, and one for all of them.
fn print_run(nights: &[Night]) {
    for (days, nights) in by_days_ahead(nights) {
        println!("\n{}", distance(days));
        print_nights(&nights);
    }
}

fn print_nights(nights: &[Night]) {
    println!(
        "{:<10}{:>7}{:>9} | {:>15} | {:>15} | {:>11} | {:>21}",
        "", "nights", "lines", "points", "minutes", "pts/min", "chance to play"
    );
    println!(
        "{:<10}{:>7}{:>9} | {:>7} {:>7} | {:>7} {:>7} | {:>11} | {:>6} {:>6} {:>7}",
        "", "", "", "miss", "lean", "miss", "lean", "miss", "said", "played", "Brier"
    );
    let mut seasons: Vec<&str> = nights.iter().map(|n| n.season.as_str()).collect();
    seasons.dedup();
    let whole = if seasons.len() > 1 { vec![None] } else { vec![] };
    for season in seasons.into_iter().map(Some).chain(whole) {
        let of: Vec<&Night> = nights.iter().filter(|n| season.is_none_or(|s| n.season == s)).collect();
        let sums = total(of.iter().copied());
        let lean = |m: &engine::scorecard::Miss| (m.said - m.had) / m.n.max(1) as f64;
        let share = |of: f64| 100.0 * of / sums.chance.n.max(1) as f64;
        println!(
            "{:<10}{:>7}{:>9} | {:>7.3} {:>+7.3} | {:>7.3} {:>+7.3} | {:>11.3} | {:>5.1}% {:>5.1}% {:>7.4}",
            season.unwrap_or("all"),
            of.len(),
            sums.points.n,
            MEASURES[0].read(&sums),
            lean(&sums.points),
            MEASURES[1].read(&sums),
            lean(&sums.minutes),
            MEASURES[2].read(&sums),
            share(sums.chance.said),
            share(sums.chance.played as f64),
            MEASURES[3].read(&sums),
        );
    }
}

fn told(reads: Reads) -> &'static str {
    match reads {
        Reads::Better => "better",
        Reads::MaybeBetter => "maybe better",
        Reads::Same => "no clear difference",
        Reads::MaybeWorse => "maybe worse",
        Reads::Worse => "worse",
    }
}

/// How a figure of the idea's stands beside the base's.
fn beside(name: &str, found: &Compared, reads: Reads) -> String {
    format!(
        "    {name:<34}{:>8.4} -> {:>8.4}  {:>+7.2}% (noise {:.2}%)  better in {} of {}  {}",
        found.base,
        found.idea,
        100.0 * found.gain,
        100.0 * found.noise,
        found.better,
        found.seasons,
        told(reads),
    )
}

/// An idea held to a base, each distance alone, a line a measure: above 0% is better. The base may know more
/// distances than the idea was run on.
fn print_compared(base: &[Night], idea: &[Night]) -> Result<(), String> {
    let base = by_days_ahead(base);
    for (days, idea) in by_days_ahead(idea) {
        let named = distance(days);
        println!("  {named}");
        let base = base.get(&days).ok_or_else(|| format!("{named}: the other run has no such nights"))?;
        for measure in MEASURES {
            let found = compare(base, &idea, measure)?;
            println!("{}", beside(measure.name(), &found, found.reads(measure.shown())));
        }
    }
    Ok(())
}

/// The ideas asked for: every one that can be tried, unless some are named.
fn to_try(args: &Args) -> Result<Vec<Idea>, String> {
    let known = match args.one("--ideas") {
        Some(path) => experiments::ideas(&fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?)?,
        None => experiments::bundled_ideas()?,
    };
    let named = args.all("--idea");
    if let Some(id) = named.iter().find(|id| !known.iter().any(|idea| idea.id == **id)) {
        let ids: Vec<&str> = known.iter().map(|idea| idea.id.as_str()).collect();
        return Err(format!("no idea is called {id}: {}", ids.join(", ")));
    }
    let wanted: Vec<Idea> = known
        .into_iter()
        .filter(|idea| if named.is_empty() { idea.needs.is_none() } else { named.contains(&idea.id) })
        .collect();
    match wanted.iter().find_map(|idea| Some((&idea.id, idea.needs.as_ref()?))) {
        Some((id, needs)) => Err(format!("{id} can't be tried yet: {needs}")),
        None => Ok(wanted),
    }
}

/// Try each idea against `model`, under the version it is known by, print what it came to and add it to `log`.
fn try_ideas(
    model: &Weights,
    ideas: &[Idea],
    run: impl Fn(&[Coefficients]) -> Result<Vec<Replayed>, String>,
    log: Option<&str>,
) -> Result<(), String> {
    let Weights { read: live, doc } = model;
    let started = Instant::now();
    let base = Base::of(&live.version, &run(std::slice::from_ref(live))?[0]);
    eprintln!("the live model in {:.1} s", started.elapsed().as_secs_f64());
    for idea in ideas {
        let started = Instant::now();
        let variants = idea.variants();
        let coeffs = variants.iter().map(|values| with(doc, values)).collect::<Result<Vec<_>, _>>();
        let coeffs = coeffs.map_err(|why| format!("{}: {why}", idea.id))?;
        let found = tried(&base, idea, &variants, &run(&coeffs)?, chrono::Utc::now().date_naive())?;
        print_tried(idea, &found);
        eprintln!("{} models in {:.1} s", variants.len(), started.elapsed().as_secs_f64());
        if let Some(path) = log {
            let line = serde_json::to_string(&found).map_err(|e| e.to_string())?;
            // a line the list can't read would take every other one with it
            serde_json::from_str::<Tried>(&line)
                .map_err(|e| format!("{}: the log can't take this run: {e}", idea.id))?;
            let mut file =
                fs::File::options().create(true).append(true).open(path).map_err(|e| format!("{path}: {e}"))?;
            writeln!(file, "{line}").map_err(|e| format!("{path}: {e}"))?;
        }
    }
    Ok(())
}

fn print_tried(idea: &Idea, found: &Tried) {
    let values: Vec<String> = found.values.iter().map(|(path, value)| format!("{path}={value}")).collect();
    println!("\n{}: {}", idea.id, idea.name);
    println!(
        "  {:?}, on {} nights and {} lines of {}",
        found.verdict,
        found.nights,
        found.lines,
        found.seasons.join(", ")
    );
    println!(
        "  {} (of {} tried; {} of {} seasons picked them)",
        values.join(" "),
        found.variants,
        found.agreed,
        found.seasons.len()
    );
    print_board(&found.board, &found.groups);
}

fn print_refit(found: &Refit) {
    println!("\n{}", found.held_to);
    println!("fitted again on {}: {} nights and {} lines", found.seasons.join(", "), found.nights, found.lines);
    println!("  {:<34}{:>12}{:>12}{:>8}", "moved", "was", "now", "steps");
    for moved in &found.moved {
        println!("  {:<34}{:>12}{:>12}{:>8.2}", moved.name, moved.was, moved.now, moved.steps);
    }
    print_board(&found.board, &found.groups);
    let gate = if found.passes { "it may go live" } else { "it may not go live" };
    println!("\n  {:?}: {gate}", found.verdict);
}

/// The scoreboard, one model held to another.
fn print_board(board: &[Mark], groups: &[GroupMark]) {
    for when in [When::Tonight, When::Tipoff, When::Week, When::Month, When::RestOfSeason] {
        println!(
            "  {}",
            match when {
                When::Tonight => "tonight, that morning",
                When::Tipoff => "tonight, as lineups lock",
                When::Week => "7 days ahead",
                When::Month => "28 days ahead",
                When::RestOfSeason => "the rest of the season",
            }
        );
        for mark in board.iter().filter(|mark| mark.when == when) {
            let name = match mark.figure {
                Figure::Points => "points",
                Figure::Minutes => "minutes",
                Figure::PointsAtHisMinutes => "points at his real minutes",
                Figure::Chance => "chance to play",
                Figure::Games => "games played",
                Figure::Pickups => "points of a pickup",
                Figure::CloseCalls => "close calls right",
            };
            println!("{}", beside(name, &mark.held, mark.reads));
        }
    }
    println!("  tonight's points, by group");
    for mark in groups {
        println!("{}", beside(&format!("{} {}", mark.by, mark.key), &mark.held, mark.reads));
    }
}

/// The preseason projection's numbers fitted on every season stored, printed beside those in use.
async fn fit_preseason(
    held: &CoefficientsDoc,
    points: &BTreeMap<String, f64>,
    out: Option<&str>,
) -> Result<(), String> {
    let rows = load::history(&connect().await?, None).await?;
    let found = preseason::fit(&rows, held, points, chrono::Utc::now())?;
    let [first, last] = &found.fitted_on.seasons;
    println!("{}: fitted on {} rows, {first} to {last}", found.version, found.fitted_on.rows);
    let tested = found.backtest.held_out.join(", ");
    println!("on {tested}, by a fit that saw none of them:");
    println!("  {:<18}{:>14}{:>18}{:>24}", "", "points a game", "share of games", "order of the best 200");
    for (name, scores) in
        [("the projection", found.backtest.model), ("last season's line", found.backtest.last_season_line)]
    {
        println!("  {name:<18}{:>14}{:>18}{:>24}", scores.fpts_pg_mae, scores.games_mae, scores.points_rho_top200);
    }
    match out {
        Some(path) => fs::write(path, preseason::text(&found)?).map_err(|e| format!("{path}: {e}")),
        None => Ok(()),
    }
}

/// Whether every saved morning asked about came out as it was stored; past seasons have none to hold to.
async fn run(args: Args) -> Result<bool, String> {
    let own = Weights::bundled()?;
    let model = match args.one("--coefficients") {
        Some("adopted") => Weights::in_force(&connect().await?, &own).await?,
        Some(path) => Weights::of(json(path)?)?,
        None => own.clone(),
    };
    let ideas = ideas(&model, args.all("--set"))?;
    let weights: Option<BTreeMap<String, f64>> = match args.one("--weights") {
        Some(path) => Some(serde_json::from_value(json(path)?).map_err(|e| format!("{path}: {e}"))?),
        None => None,
    };
    if let Some(weights) = &weights {
        // a stat it does not know is told before the minutes of work, not after
        weight_line(weights).map_err(|refused| refused.reason)?;
    }
    let preseason: Option<CoefficientsDoc> = match args.one("--preseason") {
        Some(path) => {
            // the file also holds how it was fitted and tested: only what the projection reads
            let mut doc = json(path)?;
            let fields = [
                "version",
                "curve",
                "gp_beta",
                "weights",
                "reg_minutes",
                "reg_games",
                "gp_mean",
                "gp_shrink",
                "espn_weight",
                "rookie_gp_mean",
            ];
            doc.as_object_mut()
                .ok_or_else(|| format!("{path}: not a document"))?
                .retain(|k, _| fields.contains(&k.as_str()));
            Some(serde_json::from_value(doc).map_err(|e| format!("{path}: {e}"))?)
        }
        None => None,
    };
    if args.what == What::Preseason {
        if let Some(name) = args.options.keys().find(|k| !["--preseason", "--weights", "--out"].contains(&k.as_str())) {
            return Err(format!("{name}: a fit of the preseason projection takes --preseason, --weights and --out"));
        }
        let held =
            preseason.ok_or("name the file in use (--preseason): what was not fitted is carried over from it")?;
        let weights = weights.ok_or("name the weights to score on (--weights)")?;
        return fit_preseason(&held, &weights, args.one("--out")).await.map(|()| true);
    }
    let at = match args.one("--at").unwrap_or("morning") {
        "morning" => At::Morning,
        "evening" => At::Evening,
        other => return Err(format!("--at {other}: morning or evening")),
    };
    let trying = args.what == What::Try;
    let given = |names: &[&str]| names.iter().any(|name| args.options.contains_key(*name));
    if (trying || args.what == What::Fit) && given(&["--set", "--ahead", "--against", "--at"])
        || trying && given(&["--out"])
    {
        return Err("the whole scoreboard, on a model as its file has it: no --set, --ahead, --at or --against, nor \
                    --out for an idea"
            .into());
    }
    let to_try = if trying { to_try(&args)? } else { Vec::new() };
    let ahead = args.one("--ahead").unwrap_or("0").split(',').map(|d| d.trim().parse::<i64>());
    let ahead: Vec<i64> = ahead.collect::<Result<_, _>>().map_err(|e| format!("--ahead: {e}"))?;
    if ahead.iter().any(|days| *days < 0) {
        return Err("--ahead: a night is scored on a morning no later than itself".into());
    }
    let threads = match args.one("--threads") {
        Some(n) => n.parse().map_err(|e| format!("--threads: {e}"))?,
        None => std::thread::available_parallelism().map_or(1, usize::from),
    };

    let client = connect().await?;
    let started = Instant::now();
    let mut saved = Vec::new();
    let mut whole = true;
    if args.what == What::Saved {
        for season in &args.seasons {
            saved.push(load::saved_mornings(&client, season, None).await?);
        }
        for morning in saved.iter().flatten() {
            let found = morning.check(&ideas[0].1);
            whole &= found.whole();
            println!(
                "{}  {} rows stored, {} the same{}{}",
                morning.as_of,
                found.stored,
                found.same,
                if found.missing > 0 { format!(", {} not built again", found.missing) } else { String::new() },
                found.example.map(|why| format!(", {} differ: {why}", found.differ)).unwrap_or_default(),
            );
        }
        if saved.iter().all(Vec::is_empty) {
            return Err("no morning of it is saved".into());
        }
        if weights.is_none() {
            return Ok(whole);
        }
    }
    let weights = weights.ok_or("name the weights to score on (--weights)")?;
    let settings = Settings { at, ahead, rest: false, weights };
    let chances = match args.one("--chances").unwrap_or("fitted") {
        "fitted" => adopted_table(&client).await?,
        "hand" => StatusTable::default(),
        other => return Err(format!("--chances {other}: fitted or hand")),
    };
    let mut seasons: Vec<Season> = Vec::new();
    for label in &args.seasons {
        seasons.push(load::season(&client, label, preseason.as_ref()).await?);
    }
    eprintln!("read in {:.1} s", started.elapsed().as_secs_f64());

    if args.what == What::Fit {
        let started = Instant::now();
        let found = refit(&seasons, &chances, &own.read.version, &model, &settings.weights, threads)?;
        eprintln!("fitted and scored in {:.1} s", started.elapsed().as_secs_f64());
        print_refit(&found);
        if let Some(path) = args.one("--out") {
            let doc = serde_json::to_string_pretty(&found.weights).map_err(|e| e.to_string())?;
            fs::write(path, doc + "\n").map_err(|e| format!("{path}: {e}"))?;
        }
        return Ok(true);
    }
    if trying {
        let [morning, tipoff] = Replayed::settings(&settings.weights);
        let run = |coeffs: &[Coefficients]| -> Result<Vec<Replayed>, String> {
            let mornings = replay(&seasons, coeffs, &chances, &morning, threads)?;
            let tipoffs = replay(&seasons, coeffs, &chances, &tipoff, threads)?;
            Ok(mornings.into_iter().zip(tipoffs).map(|(morning, tipoff)| Replayed { morning, tipoff }).collect())
        };
        return try_ideas(&model, &to_try, run, args.one("--log")).map(|()| true);
    }
    let started = Instant::now();
    let coeffs: Vec<Coefficients> = ideas.iter().map(|(_, c)| c.clone()).collect();
    let runs = if args.what == What::Saved {
        let mut runs = vec![Run::default(); coeffs.len()];
        for (season, saved) in seasons.iter().zip(&saved) {
            for (run, scored) in runs.iter_mut().zip(replay_saved(season, saved, &coeffs, &settings, threads)?) {
                run.nights.extend(scored.nights);
            }
        }
        runs
    } else {
        replay(&seasons, &coeffs, &chances, &settings, threads)?
    };
    eprintln!(
        "{} mornings scored on {} models in {:.1} s",
        runs[0].nights.len(),
        runs.len(),
        started.elapsed().as_secs_f64()
    );

    let base = nights(&runs[0].nights);
    println!("\n{}", coeffs[0].version);
    print_run(&base);
    if let Some(path) = args.one("--against") {
        let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let earlier: Vec<Night> =
            text.lines().map(serde_json::from_str).collect::<Result<_, _>>().map_err(|e| format!("{path}: {e}"))?;
        println!("\nagainst {path}");
        print_compared(&earlier, &base)?;
    }
    for ((label, _), run) in ideas.iter().zip(&runs).skip(1) {
        println!("\n{label}");
        print_compared(&base, &nights(&run.nights))?;
    }
    if let Some(path) = args.one("--out") {
        let mut out = fs::File::create(path).map_err(|e| format!("{path}: {e}"))?;
        for scored in &runs[0].nights {
            let line = serde_json::to_string(scored).map_err(|e| e.to_string())?;
            writeln!(out, "{line}").map_err(|e| format!("{path}: {e}"))?;
        }
    }
    Ok(whole)
}

fn main() -> ExitCode {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    match Args::read(std::env::args().skip(1)).and_then(|args| runtime.block_on(run(args))) {
        Ok(true) => ExitCode::SUCCESS,
        // a saved morning did not come out as it was stored
        Ok(false) => ExitCode::from(2),
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}
