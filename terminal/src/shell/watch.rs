//! `matchup --watch`: the matchup redrawn in place while today's games are on, until they are over
//! or ⌃C, which leaves it printed as it stood.
//!
//! The host holds one stream, the live wire's box scores (`live`), and tells of each push. A push
//! with a line of one of the matchup's players, or a game's end, has the matchup read again; so does
//! the stream coming up, since nothing says what was pushed while it was down. One read is out at a
//! time, and what is pushed meanwhile is read after it. Nothing here asks on a timer.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::Poll;

use serde::Deserialize;
use serde_json::{json, Value};

use super::cmds::signed;
use super::data::{Man, MatchDay, MatchupRead, SeatGroup};
use super::paths::ShellTeam;
use super::print::{dim, down, err, live, note, up, warn, Block, Doc, Mark, Seg};
use super::team::{
    categories, day_line, day_table, finish_line, fitting, matchup_doc, para, remarks, score_line,
};
use super::{chain, cmds, paths, paths::Where, pipe, unix, Cx, Interrupt};
use crate::generated::live::LiveSheet;

/// The players named on the line of what just changed, the biggest change first.
const NEWS: usize = 5;

/// How long after a read that failed it is tried again, each time, until one reads: the game's end
/// may have been the night's last push.
const AGAIN_MS: [u32; 4] = [2_000, 5_000, 15_000, 45_000];

struct Watch {
    now: MatchupRead,
    /// What the last read that changed anyone's points changed: the player, yours or theirs, by how much.
    news: Vec<(String, bool, f64)>,
    /// A read is out, and something was pushed since it was asked for.
    reading: bool,
    behind: bool,
    /// The stream dropped, and the host is getting it back.
    lost: bool,
    /// Why the last read failed.
    unread: Option<String>,
    /// How many reads have failed since one read.
    misses: usize,
    /// Why the host stopped following, and whether that was a failure.
    ended: Option<String>,
    failed: bool,
}

impl Watch {
    fn new(now: MatchupRead) -> Watch {
        Watch {
            now,
            news: vec![],
            reading: false,
            behind: false,
            lost: false,
            unread: None,
            misses: 0,
            ended: None,
            failed: false,
        }
    }

    /// Takes one event in; whether the matchup is to be read now.
    fn event(&mut self, e: &Value) -> bool {
        match e["event"].as_str().unwrap_or("") {
            "_up" => {
                self.lost = false;
                self.stale()
            }
            "_lost" => {
                self.lost = true;
                false
            }
            "_ended" => {
                self.ended = Some(why_ended(e));
                self.failed = e["failed"].as_bool().unwrap_or(false);
                false
            }
            "lines" => self.touched(&e["data"]) && self.stale(),
            "final" => self.stale(),
            "_read" => {
                self.reading = false;
                match serde_json::from_value(e["data"].clone()) {
                    Ok(next) => self.take(next),
                    Err(e) => self.miss(format!("the answer didn't read: {e}")),
                }
                std::mem::take(&mut self.behind) && self.stale()
            }
            "_unread" => {
                self.reading = false;
                self.miss(e["message"].as_str().unwrap_or("no answer").to_string());
                std::mem::take(&mut self.behind) && self.stale()
            }
            // Tried again, unless a push had it read meanwhile.
            "_again" => self.unread.is_some() && !self.reading && self.stale(),
            _ => false,
        }
    }

    /// What is shown is behind: read again now, or once the read that is out is back.
    fn stale(&mut self) -> bool {
        self.behind = self.reading;
        !std::mem::replace(&mut self.reading, true)
    }

    fn miss(&mut self, why: String) {
        self.unread = Some(why);
        self.misses += 1;
    }

    /// How long until a read that just failed is tried again: not while one is out, nor for ever.
    fn again(&self) -> Option<u32> {
        let waits = self.unread.is_some() && !self.reading;
        AGAIN_MS
            .get(self.misses.checked_sub(1)?)
            .copied()
            .filter(|_| waits)
    }

    fn take(&mut self, next: MatchupRead) {
        let news = changed(self.now.day.as_ref(), next.day.as_ref());
        if !news.is_empty() {
            self.news = news;
        }
        self.now = next;
        self.unread = None;
        self.misses = 0;
    }

    /// Whether a push has a line of a player on either side.
    fn touched(&self, sheet: &Value) -> bool {
        let ours: HashSet<i64> = men(self.now.day.as_ref())
            .filter_map(|(m, _)| m.player.nba_id)
            .collect();
        players_in(sheet).any(|id| ours.contains(&id))
    }

    /// Nothing more can change today: no starter of either side is on or still to play.
    fn over(&self) -> bool {
        !self.reading && self.now.day.as_ref().is_none_or(|d| !going(d))
    }

    /// How it stands with the stream, and what just changed.
    fn status(&self) -> Vec<Seg> {
        let mut parts = vec![];
        let on = self
            .now
            .day
            .as_ref()
            .is_some_and(|d| d.you.live + d.opp.live > 0);
        if self.lost {
            parts.push(vec![warn("the live scores dropped, getting them back")]);
        } else if let Some(why) = &self.unread {
            parts.push(vec![warn(format!("not read again just now: {why}"))]);
        } else if on {
            parts.push(vec![live("● live")]);
        } else {
            parts.push(vec![dim("waiting for the next game to start")]);
        }
        for (name, mine, by) in self.news.iter().take(NEWS) {
            let by = format!(" {}", signed(*by));
            parts.push(vec![
                dim(name.clone()),
                if *mine { up(by) } else { down(by) },
            ]);
        }
        parts.push(vec![dim("⌃C stops")]);
        remarks(parts)
    }

    /// What stays on the screen: the score, what just changed, and the spots that count. The bench
    /// waits for the end, so that it fits a small pane.
    fn doc(&self, cx: &Cx) -> Doc {
        let m = &self.now;
        let mut doc = vec![
            para(score_line(m)),
            para(finish_line(m)),
            para(self.status()),
        ];
        if !m.categories.is_empty() {
            doc.push(Block::Table(categories(m)));
        }
        if let Some(day) = &m.day {
            let rows = day.rows.iter().filter(|r| r.group == SeatGroup::Active);
            let counting = MatchDay {
                rows: rows.cloned().collect(),
                ..day.clone()
            };
            doc.push(Block::Line(vec![]));
            doc.push(para(day_line(cx, day)));
            doc.push(fitting(
                cx,
                vec![
                    day_table(cx, &counting, true),
                    day_table(cx, &counting, false),
                ],
            ));
        }
        doc
    }
}

fn going(d: &MatchDay) -> bool {
    [&d.you, &d.opp].iter().any(|s| s.live + s.to_play > 0)
}

/// Everyone in the day's spots, and whether he is yours.
pub(super) fn men(day: Option<&MatchDay>) -> impl Iterator<Item = (&Man, bool)> {
    let rows = day.into_iter().flat_map(|d| &d.rows);
    rows.flat_map(|r| [(r.you.as_ref(), true), (r.opp.as_ref(), false)])
        .filter_map(|(man, mine)| Some((man?, mine)))
}

/// Whose points are other than they were, the biggest change first.
pub(super) fn changed(
    before: Option<&MatchDay>,
    now: Option<&MatchDay>,
) -> Vec<(String, bool, f64)> {
    let scored = |m: &Man| m.points.filter(|_| !m.projected).unwrap_or(0.0);
    let mut out: Vec<(String, bool, f64)> = men(now)
        .filter_map(|(man, mine)| {
            let same = |(b, side): &(&Man, bool)| *side == mine && b.player.name == man.player.name;
            let by = scored(man) - men(before).find(same).map_or(0.0, |(b, _)| scored(b));
            (by.abs() >= 0.05).then(|| (man.player.name.clone(), mine, by))
        })
        .collect();
    out.sort_by(|a, b| b.2.abs().total_cmp(&a.2.abs()));
    out
}

/// Why there are no more scores to follow, and what to do about it where there is something to do.
fn why_ended(e: &Value) -> String {
    let why = e["message"].as_str().unwrap_or("the stream ended");
    match e["code"].as_str() {
        Some("NO_STREAM") => why.to_string(),
        _ => format!("{why}: run it again to go on"),
    }
}

/// Keeps `first`, today's matchup as it was just read, up to date until today's games are over.
pub(super) async fn follow(cx: &Cx, team: &ShellTeam, first: MatchupRead) {
    let watch = RefCell::new(Watch::new(first));
    let end = |why: String| {
        let mut doc = matchup_doc(cx, &watch.borrow().now);
        doc.push(note(why));
        cx.land(doc);
    };
    if watch.borrow().over() {
        return end("nobody left to play today: nothing to watch".into());
    }
    let stream = cx.stream();
    cx.on_interrupt(Interrupt::Soft(Some((
        "plays_stop",
        json!({ "stream": stream }),
    ))));
    let show = || cx.live_until(watch.borrow().doc(cx), Mark::default());
    show();
    cx.call_into(stream, "live", json!({ "stream": stream }), |a| match a {
        Ok(_) => json!({ "event": "_ended" }),
        Err(f) => {
            json!({ "event": "_ended", "message": f.message, "code": f.code, "failed": true })
        }
    });
    let done = Rc::new(Cell::new(false));
    let over = done.clone();
    let ends = Box::pin(poll_fn(move |_| match over.get() {
        true => Poll::Ready(Ok(Value::Null)),
        false => Poll::Pending,
    }));
    let reading = cx.read_stream(stream, ends, |e| {
        if done.get() {
            return;
        }
        if watch.borrow_mut().event(&e) {
            let query = json!({ "teamId": team.id, "what": "matchup", "query": { "day": null } });
            cx.call_into(stream, "terminal", query, |a| match a {
                Ok(data) => json!({ "event": "_read", "data": data }),
                Err(f) => json!({ "event": "_unread", "message": f.message }),
            });
        }
        let missed = matches!(e["event"].as_str(), Some("_read" | "_unread"));
        if let Some(ms) = watch.borrow().again().filter(|_| missed) {
            cx.call_into(
                stream,
                "sleep",
                json!({ "ms": ms }),
                |_| json!({ "event": "_again" }),
            );
        }
        done.set(watch.borrow().ended.is_some() || watch.borrow().over());
        show();
    });
    if cx.or_stop(reading).await.is_none() {
        cx.st_mut(|st| st.streams.remove(&stream));
        return end("^C · stopped".into());
    }
    let ended = watch.borrow().ended.clone();
    match ended {
        Some(why) => {
            if watch.borrow().failed {
                cx.fail();
            }
            end(why)
        }
        None => {
            cx.tell("plays_stop", json!({ "stream": stream }));
            end("today's games are over".into());
        }
    }
}

// ---------------------------------------------------------------------------
// `watch <command>`
// ---------------------------------------------------------------------------

/// What the scores change: the commands `watch` has something to redraw for.
const MOVES: [&str; 7] = ["matchup", "games", "who", "roster", "cat", "ls", "today"];

/// `watch <command>`: what it prints, printed again in place each time the scores change, until ⌃C.
/// The box scores are pushed (as for [`follow`]), so nothing asks on a timer the way Unix's does;
/// one run is out at a time, and what is pushed meanwhile has it run once more.
pub(super) async fn command(cx: &Cx, args: &[String]) {
    // `watch "games | grep SAS"`: a line of its own, in quotes.
    let line = match args {
        [] => {
            let why = "what? watch games, watch cat ., watch \"roster | sort -r gm\"";
            return cx.print(vec![err("watch", why)]);
        }
        [one] => one.clone(),
        many => unix::line_of(many),
    };
    if chain::commands(&line).len() > 1 {
        let why = "one command at a time, not two with a &&: watch games";
        return cx.print(vec![err("watch", why)]);
    }
    let words = paths::tokenize(pipe::stages(&line)[0]);
    // A file by its name alone is the line that prints it: `watch lineup`.
    let file = words.first().and_then(|w| {
        let name = paths::fold(w);
        let alone = cmds::find(&name).is_none() && !unix::knows(&name);
        cx.st(|s| s.file_here(&name)).filter(|_| alone)
    });
    let words = file.map_or(words, |f| paths::tokenize(f.line));
    let words = unix::meant(&words).unwrap_or(words);
    let name = words.first().map_or(String::new(), |w| paths::fold(w));
    // `watch at thu games` is that line's own command.
    let runs = match name.as_str() {
        "at" => words.get(2).map_or(String::new(), |w| paths::fold(w)),
        _ => name.clone(),
    };
    if !MOVES.contains(&runs.as_str()) {
        let why = match cmds::find(&runs).is_some() || unix::knows(&runs) {
            true => format!(
                "the scores don't change {runs}: it takes {}",
                MOVES.join(", ")
            ),
            false => format!("no command {runs}: it takes {}", MOVES.join(", ")),
        };
        return cx.print(vec![err("watch", why)]);
    }
    if name == "matchup" && pipe::stages(&line).len() == 1 {
        let own = [&words[..], &["--watch".to_string()]].concat();
        return cmds::run_line(cx.clone(), unix::line_of(&own)).await;
    }
    if cx.batch() {
        return cx.print(pipe::output(cx, &line).await);
    }
    cx.wait(format!("{line}…"));
    let first = pipe::output(cx, &line).await;
    if first.iter().all(|b| matches!(b, Block::Err(_))) {
        return cx.land(first);
    }
    let shown = Rc::new(RefCell::new(first));
    // Someone of the matchup or of what is shown has to have scored, but for the night's games.
    let ours = |id: i64| {
        let side = |p: &paths::ShellPlayer| p.place() != Where::Fa && p.nba_id == Some(id);
        runs == "games" || cx.players().iter().any(side) || names(&shown.borrow(), id)
    };
    let stream = cx.stream();
    cx.on_interrupt(Interrupt::Soft(Some((
        "plays_stop",
        json!({ "stream": stream }),
    ))));
    let lost = Cell::new(false);
    let show = || {
        let state = match lost.get() {
            true => warn("the live scores dropped, getting them back"),
            false => live("● live"),
        };
        let mut doc = vec![para(remarks(vec![
            vec![dim(format!("watch {line}"))],
            vec![state],
            vec![dim("⌃C stops")],
        ]))];
        doc.push(Block::Line(vec![]));
        doc.extend(shown.borrow().iter().cloned());
        cx.live_until(doc, Mark::default());
    };
    show();
    cx.call_into(stream, "live", json!({ "stream": stream }), |a| match a {
        Ok(_) => json!({ "event": "_ended" }),
        Err(f) => json!({ "event": "_ended", "message": f.message, "code": f.code }),
    });
    let ended: Rc<RefCell<Option<String>>> = Rc::default();
    let over = ended.clone();
    let ends = Box::pin(poll_fn(move |_| match over.borrow().is_some() {
        true => Poll::Ready(Ok(Value::Null)),
        false => Poll::Pending,
    }));
    let (mut running, mut behind, mut first) = (false, false, true);
    let reading = cx.read_stream(stream, ends, |e| {
        let stale = match e["event"].as_str().unwrap_or("") {
            // What was pushed while it was down is unknown; it was only just run when it comes up first.
            "_up" => !std::mem::take(&mut first) || lost.replace(false),
            "_lost" => {
                lost.set(true);
                false
            }
            "lines" => players_in(&e["data"]).any(ours),
            "final" => true,
            "_ran" => {
                running = false;
                std::mem::take(&mut behind)
            }
            "_ended" => {
                *ended.borrow_mut() = Some(why_ended(&e));
                false
            }
            _ => false,
        };
        if stale && running {
            behind = true;
        } else if stale {
            running = true;
            run_into(cx, stream, line.clone(), shown.clone());
        }
        show();
    });
    let stopped = cx.or_stop(reading).await.is_none();
    cx.st_mut(|st| st.streams.remove(&stream));
    let mut doc = shown.take();
    doc.push(match &*ended.borrow() {
        Some(why) if !stopped => {
            cx.fail();
            note(why.clone())
        }
        _ => note("^C · stopped"),
    });
    cx.land(doc);
}

/// Runs the line beside the command, and says so on the stream once what it printed is in `shown`.
fn run_into(cx: &Cx, stream: u32, line: String, shown: Rc<RefCell<Doc>>) {
    let own = cx.clone();
    cx.beside(async move {
        let doc = pipe::output(&own, &line).await;
        shown.replace(doc);
        own.push(stream, json!({ "event": "_ran" }));
    });
}

/// Whether a doc names this player: a name links to his page in Scout.
fn names(doc: &Doc, nba_id: i64) -> bool {
    let page = format!("/scout?p={nba_id}");
    let his = |s: &Seg| {
        let link = s.link.as_deref().and_then(|l| l.split_once(&page));
        link.is_some_and(|(_, rest)| !rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    doc.iter().any(|b| match b {
        Block::Table(t) => t.rows.iter().flatten().flatten().any(his),
        Block::Line(segs) | Block::Err(segs) | Block::Para { segs, .. } => segs.iter().any(his),
        Block::Draw { .. } => false,
    })
}

/// The NBA ids of the players a push has lines of.
fn players_in(sheet: &Value) -> impl Iterator<Item = i64> {
    let sheet = LiveSheet::deserialize(sheet).unwrap_or_default();
    sheet.lines.into_iter().map(|l| l.player_id)
}
