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

use serde_json::{json, Value};

use super::cmds::signed;
use super::data::{Man, MatchDay, MatchupRead};
use super::paths::ShellTeam;
use super::print::{dim, down, live, note, up, warn, Block, Doc, Mark, Seg};
use super::team::{
    categories, day_line, day_table, finish_line, fitting, matchup_doc, para, remarks, score_line,
};
use super::{Cx, Interrupt};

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
                let why = e["message"].as_str().unwrap_or("the stream ended");
                self.ended = Some(why.to_string());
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
        let news = changed(&self.now, &next);
        if !news.is_empty() {
            self.news = news;
        }
        self.now = next;
        self.unread = None;
        self.misses = 0;
    }

    /// Whether a push has a line of a player on either side.
    fn touched(&self, sheet: &Value) -> bool {
        let ours: HashSet<i64> = men(&self.now)
            .filter_map(|(m, _)| m.player.nba_id)
            .collect();
        let lines = sheet["lines"].as_array().map_or(&[][..], Vec::as_slice);
        lines
            .iter()
            .filter_map(|l| l["player_id"].as_i64())
            .any(|id| ours.contains(&id))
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
            let rows = day.rows.iter().filter(|r| r.group == "active");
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
fn men(m: &MatchupRead) -> impl Iterator<Item = (&Man, bool)> {
    let rows = m.day.iter().flat_map(|d| &d.rows);
    rows.flat_map(|r| [(r.you.as_ref(), true), (r.opp.as_ref(), false)])
        .filter_map(|(man, mine)| Some((man?, mine)))
}

/// Whose points are other than they were, the biggest change first.
fn changed(before: &MatchupRead, now: &MatchupRead) -> Vec<(String, bool, f64)> {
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
        Err(f) => json!({ "event": "_ended", "message": f.message, "failed": true }),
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
            end(format!("{why}: run it again to go on"))
        }
        None => {
            cx.tell("plays_stop", json!({ "stream": stream }));
            end("today's games are over".into());
        }
    }
}
