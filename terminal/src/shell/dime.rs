//! `dime`: a question to Dime from wherever the prompt is, answered the way an agent answers in a
//! terminal: a line for each lookup as it runs, then the answer as it is written. The chat is an
//! ordinary AI desk conversation pinned to the cwd's team, so it is saved there; `dime -c` asks the
//! last chat from the same place a follow-up.
//!
//! The turn carries where it was asked from (`place`), so "this page" means the folder the prompt is
//! in and the page behind it. Dime reads that place with its own tools: the shell never hands it
//! numbers, so every number in the answer still comes from a lookup.
//!
//! ⌃C stops reading: the server runs a turn to its end whatever the shell does, so the answer still
//! lands on the AI desk.

use std::cell::RefCell;

use serde::Deserialize;
use serde_json::{json, Value};

use super::cat::PATIENCE_MS;
use super::paths::{path_text, Where};
use super::print::{
    acc, app_link, bold, dim, down, err, live, mid, note, plain, Block, Doc, Mark, Seg, Table,
};
use super::writes::{self, Proposed};
use super::{Cx, Interrupt, LetGo};

/// The longest question the server takes (backend AGENT_MESSAGE_MAX).
pub const QUESTION_MAX: usize = 2000;
/// The longest place the server takes (backend AGENT_PLACE_MAX), in characters.
pub const PLACE_MAX: usize = 300;
/// Rows a table shows here; the rest are on the AI desk.
pub const TABLE_ROWS: usize = 12;
/// The chips that move players on ESPN (an add / drop, a scheduled pickup, a day's lineup): once the
/// answer ends, the terminal asks each as its own write. Dime's steering chips (holds, lanes, a
/// pickup's cancel) change no roster and are applied on the AI desk.
pub const SENDABLE: [&str; 3] = ["transaction", "scheduled", "lineup"];

fn sendable(b: &Value) -> bool {
    b["type"] == "proposal"
        && b["state"] == "proposed"
        && SENDABLE.contains(&b["kind"].as_str().unwrap_or(""))
}

/// The moves the answer proposed that the terminal can send, in the order they came, each once.
pub(crate) fn proposed(run: &Run) -> Vec<Proposed> {
    let mut out: Vec<Proposed> = vec![];
    for item in &run.items {
        let Item::Block(b) = item else { continue };
        let (Some(proposal), Some(team)) = (b["proposal_id"].as_i64(), b["team_id"].as_i64())
        else {
            continue;
        };
        if sendable(b) && !out.iter().any(|p| p.proposal == proposal) {
            let summary = b["summary"].as_str().unwrap_or("").to_string();
            out.push(Proposed {
                proposal,
                team,
                summary,
            });
        }
    }
    out
}

/// What `dime` was asked: a follow-up or not, and the question without the shell's quotes.
pub fn parse(rest: &str) -> Result<(bool, String), String> {
    let mut q = rest.trim();
    let mut follow = false;
    for flag in ["-c", "--continue"] {
        if let Some(after) = q.strip_prefix(flag) {
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                follow = true;
                q = after.trim();
                break;
            }
        }
    }
    let mut q = q.to_string();
    let chars: Vec<char> = q.chars().collect();
    if chars.len() >= 2
        && (chars[0] == '"' || chars[0] == '\'')
        && chars[chars.len() - 1] == chars[0]
    {
        q = chars[1..chars.len() - 1]
            .iter()
            .collect::<String>()
            .trim()
            .to_string();
    }
    if q.is_empty() {
        return Err(if follow {
            "ask the follow-up: dime -c what about tomorrow"
        } else {
            "ask something: dime what is the page telling me"
        }
        .into());
    }
    if q.chars().count() > QUESTION_MAX {
        return Err(format!(
            "that is longer than Dime reads ({} characters)",
            "2,000"
        ));
    }
    Ok((follow, q))
}

/// Where the question was asked, for the turn's header: the prompt's place and what the shell reads
/// there, then the page behind it, cut at the server's limit (by characters, never inside one).
/// The prompt leads: "here" is where the terminal is (James, 2026-12-21).
pub fn place_text(cwd: &str, here: Option<&str>, page: Option<&str>) -> String {
    let mut text = format!("the terminal pane at {cwd}");
    if let Some(h) = here.filter(|h| !h.is_empty()) {
        text.push_str(&format!(" ({h})"));
    }
    if let Some(p) = page.filter(|p| !p.is_empty()) {
        text.push_str(&format!("; the page behind it is {p}"));
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(PLACE_MAX).collect()
}

// ---------------------------------------------------------------------------
// A run: what has come in so far
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Tool { tool: String, text: String },
    Note(String),
    Text(String),
    Block(Value),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Streaming,
    Done,
    Failed,
    /// ⌃C: the shell stopped reading; the turn finishes on the server anyway.
    Stopped,
    /// The stream dropped after the server took the turn, which finishes there too.
    Cut,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Spend {
    pub month_usd: f64,
    pub cap_usd: f64,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct TurnDone {
    pub outcome: String,
    pub cost_usd: f64,
    pub duration_ms: f64,
    pub spend: Option<Spend>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub follow: bool,
    /// What it reads: "/paint-beasts · Paint Beasts · week 4".
    pub label: String,
    pub demo: bool,
    pub conversation: Option<i64>,
    pub phase: Phase,
    pub items: Vec<Item>,
    /// What Dime is doing now; None once it is writing or finished.
    pub status: Option<String>,
    pub error: Option<String>,
    pub done: Option<TurnDone>,
    /// A line under the head, such as a follow-up that found no chat to follow.
    pub note: Option<String>,
    /// The question went out; a ⌃C before this sent nothing.
    pub asked: bool,
    /// The server took the turn: from here on it finishes it, whatever the shell does.
    pub taken: bool,
}

impl Run {
    pub fn new(follow: bool, label: String, demo: bool) -> Self {
        Run {
            follow,
            label,
            demo,
            conversation: None,
            phase: Phase::Starting,
            items: vec![],
            status: Some("Thinking".into()),
            error: None,
            done: None,
            note: None,
            asked: false,
            taken: false,
        }
    }

    pub fn live(&self) -> bool {
        matches!(self.phase, Phase::Starting | Phase::Streaming)
    }

    /// Dime is still at it, and hasn't said a word of the answer.
    fn unanswered(&self) -> bool {
        let said = |i: &Item| matches!(i, Item::Text(_) | Item::Block(_));
        self.live() && !self.items.iter().any(said)
    }

    /// One more event of the answer's stream (`{event, data}`, as the AI desk reads it).
    pub fn event(&mut self, e: &Value) {
        let data = &e["data"];
        let s = |v: &Value| v.as_str().unwrap_or("").to_string();
        match e["event"].as_str().unwrap_or("") {
            "status" => {
                let text = s(&data["text"]);
                match data["kind"].as_str() {
                    Some("tool") => self.items.push(Item::Tool {
                        tool: data["tool"].as_str().unwrap_or("lookup").into(),
                        text: text.clone(),
                    }),
                    Some("note") => self.items.push(Item::Note(text.clone())),
                    // A step's "Thinking" says only that the last lookup is done: no line of its own.
                    _ => {}
                }
                self.phase = Phase::Streaming;
                self.status = Some(text);
            }
            "text" => {
                let delta = s(&data["delta"]);
                match self.items.last_mut() {
                    Some(Item::Text(t)) => t.push_str(&delta),
                    _ => self.items.push(Item::Text(delta)),
                }
                self.phase = Phase::Streaming;
                self.status = None;
            }
            "block" => {
                self.items.push(Item::Block(data.clone()));
                self.phase = Phase::Streaming;
            }
            "error" => self.error = Some(s(&data["message"])),
            "done" => {
                let done: TurnDone = serde_json::from_value(data.clone()).unwrap_or_default();
                self.status = None;
                self.phase = if self.error.is_some() || done.outcome != "ok" {
                    Phase::Failed
                } else {
                    Phase::Done
                };
                self.done = Some(done);
            }
            _ => {}
        }
    }
}

/// The end of a run: what it cost and took, and the month so far.
pub fn cost(done: &TurnDone) -> String {
    let places = if done.cost_usd < 0.1 { 3 } else { 2 };
    let mut parts = vec![
        format!("${:.places$}", done.cost_usd),
        format!("{:.1} s", done.duration_ms / 1000.0),
    ];
    if let Some(s) = &done.spend {
        parts.push(format!(
            "${:.2} of ${:.2} this month",
            s.month_usd, s.cap_usd
        ));
    }
    parts.join(" · ")
}

/// A piece of the answer's prose: plain, `code` (a command, a name) or **bold**.
#[derive(Debug, Clone, PartialEq)]
pub enum Span {
    Plain(String),
    Code(String),
    Bold(String),
}

/// The answer's inline marks, as a terminal shows them; anything else stays as written.
#[cfg(test)]
pub fn spans(text: &str) -> Vec<Span> {
    spans_open(text).0
}

impl Span {
    fn text(&self) -> &str {
        match self {
            Span::Plain(t) | Span::Code(t) | Span::Bold(t) => t,
        }
    }
}

/// [`spans`], and where the first mark still open shows, as a byte of the shown text: a `*` or a
/// backtick shown as written may yet open or close a mark, and so may bold that runs to the end.
/// What shows before it stays the same whatever comes next.
pub fn spans_open(text: &str) -> (Vec<Span>, Option<usize>) {
    let mut out: Vec<Span> = vec![];
    let mut plain_run = String::new();
    // Bytes shown by the spans in `out`.
    let mut shown = 0usize;
    let mut open: Option<usize> = None;
    let mut rest = text;
    while !rest.is_empty() {
        let mark = if let Some(after) = rest.strip_prefix('`') {
            after
                .find(['`', '\n'])
                .filter(|&i| i > 0 && after[i..].starts_with('`'))
                .map(|i| (Span::Code(after[..i].to_string()), i + 2, false))
        } else if let Some(after) = rest.strip_prefix("**") {
            // Bold with no close yet runs to the end, so its marks don't flash while it's written.
            match after.find("**") {
                Some(i) => (i > 0 && !after[..i].contains(['*', '\n']))
                    .then(|| (Span::Bold(after[..i].to_string()), i + 4, false)),
                None => (!after.is_empty() && !after.contains(['*', '\n']))
                    .then(|| (Span::Bold(after.to_string()), after.len() + 2, true)),
            }
        } else {
            None
        };
        match mark {
            Some((span, len, unclosed)) => {
                if !plain_run.is_empty() {
                    shown += plain_run.len();
                    out.push(Span::Plain(std::mem::take(&mut plain_run)));
                }
                if unclosed {
                    open.get_or_insert(shown);
                }
                shown += span.text().len();
                out.push(span);
                rest = &rest[len..];
            }
            None => {
                let ch = rest.chars().next().unwrap_or(' ');
                if matches!(ch, '*' | '`') {
                    open.get_or_insert(shown + plain_run.len());
                }
                plain_run.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    if !plain_run.is_empty() {
        out.push(Span::Plain(plain_run));
    }
    (out, open)
}

/// The answer's paragraphs (blank lines part them); a lone line break stays inside its paragraph.
pub fn paragraphs(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur: Vec<&str> = vec![];
    for line in text.split('\n') {
        if line.trim().is_empty() {
            if !cur.is_empty() {
                out.push(cur.join(" ").trim_end().to_string());
                cur.clear();
            }
        } else {
            cur.push(line);
        }
    }
    if !cur.is_empty() {
        out.push(cur.join(" ").trim_end().to_string());
    }
    out.into_iter().filter(|p| !p.is_empty()).collect()
}

fn cell_text(v: &Value) -> String {
    match v {
        Value::Null => "·".into(),
        Value::String(s) if s.is_empty() => "·".into(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "yes" } else { "no" }.into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => {
                let f = n.as_f64().unwrap_or(0.0);
                let r = (f * 100.0).round() / 100.0;
                if r.fract() == 0.0 {
                    format!("{r:.0}")
                } else {
                    format!("{r}")
                }
            }
        },
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// What it prints
// ---------------------------------------------------------------------------

/// The AI desk, at the chat once it has one: a link (the demo has no desk).
fn desk(origin: &str, run: &Run) -> Seg {
    let path = run
        .conversation
        .map(|c| format!("/ai?c={c}"))
        .unwrap_or_else(|| "/ai".into());
    plain("AI desk").linked((!run.demo).then(|| app_link(origin, &path)))
}

/// One answer: what it reads, a line per lookup, the answer, and how it ended.
pub fn render(run: &Run, origin: &str, clock: &Clock) -> Doc {
    render_live(run, origin, clock).0
}

/// [`render`], and how far the doc can't change any more ([`Cx::live_until`]): up to a lookup
/// still running, the word being written (or the word of a mark still open), the status and the
/// foot. Once the answer ends, all of it.
pub fn render_live(run: &Run, origin: &str, clock: &Clock) -> (Doc, Mark) {
    let mut doc: Doc = vec![];
    let mut settled: Option<Mark> = None;
    // Nothing from here on is settled (the first place named wins).
    let hold = |settled: &mut Option<Mark>, block: usize, unit: usize| {
        settled.get_or_insert(Mark { block, unit });
    };
    let reads = if run.follow {
        " follows up ·"
    } else {
        " reads"
    };
    doc.push(Block::Line(vec![
        acc("●"),
        plain(" "),
        bold("Dime"),
        dim(format!("{reads} {}", run.label)),
    ]));
    if let Some(n) = &run.note {
        doc.push(note(n.clone()));
    }
    let live_now = run.live();
    let n = run.items.len();
    for (i, item) in run.items.iter().enumerate() {
        let last = i + 1 == n;
        match item {
            Item::Tool { tool, text } => {
                let mut segs = vec![dim("  ⎿ "), mid(tool.clone()), dim(format!(" {text}"))];
                if live_now && last && run.status.is_some() {
                    hold(&mut settled, doc.len(), 0);
                    segs.push(super::print::live(" ●"));
                }
                doc.push(Block::Line(segs));
            }
            Item::Note(text) => doc.push(note(format!("· {text}"))),
            Item::Text(text) => {
                let paras = paragraphs(text);
                let k = paras.len();
                for (j, p) in paras.into_iter().enumerate() {
                    if j > 0 {
                        doc.push(Block::Line(vec![]));
                    }
                    let (spans, open) = spans_open(&p);
                    let shown: String = spans.iter().map(Span::text).collect();
                    let mut segs: Vec<Seg> = spans
                        .into_iter()
                        .map(|s| match s {
                            Span::Plain(t) => plain(t),
                            Span::Code(t) => acc(t),
                            Span::Bold(t) => bold(t),
                        })
                        .collect();
                    if live_now && last && j + 1 == k {
                        // The last word may grow, and an open mark's word may yet change.
                        let at = open.unwrap_or(shown.len());
                        let word = shown[..at].rfind(' ').map_or(0, |i| i + 1);
                        hold(&mut settled, doc.len(), word);
                        segs.push(plain(" ▌"));
                    }
                    doc.push(Block::Para { segs, indent: 2 });
                }
            }
            Item::Block(b) => block(&mut doc, b, origin, clock),
        }
    }
    if live_now {
        hold(&mut settled, doc.len(), 0);
    }
    if live_now && run.status.is_some() && !matches!(run.items.last(), Some(Item::Tool { .. })) {
        doc.push(Block::Line(vec![
            live("  ◌ "),
            dim(run.status.clone().unwrap_or_default()),
        ]));
    }
    if let Some(e) = &run.error {
        doc.push(Block::Line(vec![down("  ✗ "), plain(e.clone())]));
    }
    let cost_tail = run.done.as_ref().map(|d| dim(format!(" · {}", cost(d))));
    let foot: Option<Vec<Seg>> = match run.phase {
        Phase::Starting | Phase::Streaming => Some(vec![dim(if run.demo {
            "  ⌃C stops"
        } else {
            "  ⌃C stops reading · the answer is saved on the AI desk either way"
        })]),
        Phase::Stopped if run.demo => Some(vec![dim("  ^C · stopped")]),
        Phase::Stopped if !run.asked => {
            Some(vec![dim("  ^C · stopped before asking: nothing was sent")])
        }
        Phase::Stopped if !run.taken => Some(vec![
            dim("  ^C · stopped as the question went: if Dime got it, the answer lands on the "),
            desk(origin, run),
        ]),
        Phase::Stopped => Some(vec![
            dim("  ^C · stopped reading: Dime still finishes this answer and saves it on the "),
            desk(origin, run),
        ]),
        Phase::Cut => Some(vec![
            dim("  the stream dropped: Dime finishes this answer and saves it on the "),
            desk(origin, run),
        ]),
        Phase::Failed if run.conversation.is_some() && run.done.is_some() => {
            let mut s = vec![dim("  saved on the "), desk(origin, run)];
            s.extend(cost_tail);
            Some(s)
        }
        Phase::Failed => None,
        Phase::Done if run.demo => Some(vec![dim(
            "  demo: a sample of how Dime answers here · sign in to ask it about your own teams",
        )]),
        Phase::Done => {
            let mut s = vec![
                dim("  "),
                bold("dime -c"),
                dim(" follows up · saved on the "),
                desk(origin, run),
            ];
            s.extend(cost_tail);
            Some(s)
        }
    };
    if let Some(f) = foot {
        doc.push(Block::Para { segs: f, indent: 2 });
    }
    let settled = if live_now { settled } else { None };
    (doc, settled.unwrap_or(Mark::END))
}

/// A path inside the app (`/week?team=3`); anything else is shown without a link.
fn app_path(href: &str) -> bool {
    href.starts_with('/')
        && !href.starts_with("//")
        && !href.contains(char::is_whitespace)
        && !href.contains(char::is_control)
        && !href.contains('\\')
}

fn block(doc: &mut Doc, b: &Value, origin: &str, clock: &Clock) {
    let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
    match b["type"].as_str().unwrap_or("") {
        "table" => {
            let cols = b["columns"].as_array().cloned().unwrap_or_default();
            let rows = b["rows"].as_array().cloned().unwrap_or_default();
            let shown: Vec<&Value> = rows.iter().take(TABLE_ROWS).collect();
            let cell = |r: &Value, i: usize| -> Value {
                match r {
                    Value::Array(a) => a.get(i).cloned().unwrap_or(Value::Null),
                    Value::Object(_) => r[cols[i]["key"].as_str().unwrap_or("")].clone(),
                    _ => Value::Null,
                }
            };
            let head: Vec<String> = (0..cols.len())
                .map(|i| {
                    let label = cols[i]["label"].as_str().unwrap_or("").to_string();
                    let cells: Vec<Value> = shown
                        .iter()
                        .map(|r| cell(r, i))
                        .filter(|v| !v.is_null() && v.as_str() != Some(""))
                        .collect();
                    if !cells.is_empty() && cells.iter().all(Value::is_number) {
                        format!(">{label}")
                    } else {
                        label
                    }
                })
                .collect();
            let head_refs: Vec<&str> = head.iter().map(String::as_str).collect();
            let mut t = Table::headed(&head_refs);
            t.indent = 4;
            for r in &shown {
                let row = (0..cols.len())
                    .map(|i| {
                        let text = cell_text(&cell(r, i));
                        let cut: String = if text.chars().count() > 28 {
                            text.chars().take(27).chain(['…']).collect()
                        } else {
                            text
                        };
                        vec![plain(cut)]
                    })
                    .collect();
                t = t.row(row);
            }
            doc.push(Block::Line(vec![dim("  ▦ "), mid(s("title"))]));
            doc.push(Block::Table(t));
            let total = b["total_rows"].as_u64().unwrap_or(0) as usize;
            let more = total.max(rows.len()).saturating_sub(shown.len());
            if more > 0 {
                doc.push(Block::Line(vec![dim(format!(
                    "    … {more} more on the AI desk"
                ))]));
            }
        }
        "chart" => doc.push(Block::Line(vec![
            dim("  ▤ "),
            plain(s("title")),
            dim(" · a chart: see it on the AI desk"),
        ])),
        "proposal" => {
            let state = match b["state"].as_str().unwrap_or("") {
                // Asked as a write once the answer ends; an answer cut short leaves it on the AI desk.
                "proposed" if sendable(b) => "proposed",
                "proposed" => "apply it on the AI desk",
                "sent" => "sent",
                "dismissed" => "dismissed",
                "expired" => "expired",
                "shadow" => "a review: not sent",
                other => other,
            };
            doc.push(Block::Line(vec![
                acc("  ◆ "),
                bold(s("summary")),
                dim(format!(" · {state}")),
            ]));
            let reason = s("reason");
            if !reason.is_empty() {
                doc.push(Block::Para {
                    segs: vec![dim(reason)],
                    indent: 4,
                });
            }
        }
        "place" => {
            let href = s("href");
            let link = app_path(&href).then(|| app_link(origin, &href));
            let mut segs = vec![dim("  → "), plain(s("steps")).linked(link)];
            if b["matches_build"].as_bool() == Some(false) {
                segs.push(dim(" · may have changed"));
            }
            doc.push(Block::Line(segs));
        }
        "ask" => {
            let state = s("state");
            let when = clock.weekday_time(&s("due_at"));
            let said = if state == "pending" {
                "saved for".to_string()
            } else {
                state
            };
            doc.push(Block::Line(vec![
                dim("  ⏲ "),
                plain(s("what")),
                dim(format!(" · {said} {when}")),
            ]));
        }
        // A check-in's logged call: only check-ins write them.
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Times, in the viewer's zone
// ---------------------------------------------------------------------------

/// The viewer's clock: minutes east of UTC, and the zone's short name.
#[derive(Debug, Clone, Default)]
pub struct Clock {
    pub offset_min: i32,
    pub name: String,
}

impl Clock {
    /// An instant (`2026-12-22T00:30:00Z`) as "Tue 7:30 PM ET" in the viewer's zone.
    pub fn weekday_time(&self, iso: &str) -> String {
        let Some(t) = epoch_seconds(iso) else {
            return String::new();
        };
        let local = t + i64::from(self.offset_min) * 60;
        let days = local.div_euclid(86_400);
        let secs = local.rem_euclid(86_400);
        let weekday =
            ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
        let (h, m) = (secs / 3600, secs % 3600 / 60);
        let (h12, ampm) = match h {
            0 => (12, "AM"),
            1..=11 => (h, "AM"),
            12 => (12, "PM"),
            _ => (h - 12, "PM"),
        };
        let zone = if self.name.is_empty() {
            String::new()
        } else {
            format!(" {}", self.name)
        };
        format!("{weekday} {h12}:{m:02} {ampm}{zone}")
    }
}

/// Seconds since 1970 of an ISO 8601 instant with a zone (`Z` or `±hh:mm`); a time with none is UTC.
pub(super) fn epoch_seconds(iso: &str) -> Option<i64> {
    let (date, time) = iso.split_once(['T', ' '])?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, mo, da) = (d.next()??, d.next()??, d.next()??);
    let (clock, zone) = match time.find(['Z', '+', '-']) {
        Some(i) => (&time[..i], &time[i..]),
        None => (time, ""),
    };
    let mut c = clock.split(':');
    let h: i64 = c.next()?.parse().ok()?;
    let mi: i64 = c.next().unwrap_or("0").parse().ok()?;
    let s: f64 = c.next().unwrap_or("0").parse().ok()?;
    let off = match zone {
        "" | "Z" => 0,
        z => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let mut p = z[1..].split(':');
            let oh: i64 = p.next()?.parse().ok()?;
            let om: i64 = p.next().unwrap_or("0").parse().ok()?;
            sign * (oh * 3600 + om * 60)
        }
    };
    // Days from 1970-01-01 to the date (Howard Hinnant's days_from_civil).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + da - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + mi * 60 + s as i64 - off)
}

// ---------------------------------------------------------------------------
// The demo's sample
// ---------------------------------------------------------------------------

/// The demo's sample answer, as events and how long after the last each comes (ms): the demo sends
/// nothing, so it shows how a run reads, with no numbers in it, and the roster it would read.
pub fn demo_beats(
    label: &str,
    roster: &[(String, Option<String>, Option<String>)],
) -> Vec<(u32, Value)> {
    let status = |text: &str, tool: &str| json!({ "event": "status", "data": { "text": text, "kind": "tool", "tool": tool } });
    let mut beats = vec![
        (350, status("Reading your teams", "get_my_teams")),
        (500, status("Reading your matchup", "get_matchup")),
        (550, status("Reading projections", "get_projections")),
        (450, status("Reading the schedule", "get_schedule")),
        (
            600,
            json!({ "event": "status", "data": { "text": "Thinking", "kind": "step" } }),
        ),
    ];
    let answer = format!(
        "This is the demo, so this answer is a sample and nothing was sent. Signed in, Dime reads the place you asked from (here, {label}) \
         with lookups like the ones above, then answers in this pane: where the matchup stands, which nights you win and lose, and the moves worth making.\n\n\
         Its moves come as chips on the AI desk, where you stage them. `dime -c` asks a follow-up, and every chat is saved on the AI desk."
    );
    let mut word = String::new();
    for ch in answer.chars() {
        if !ch.is_whitespace() && word.ends_with(char::is_whitespace) {
            beats.push((
                28,
                json!({ "event": "text", "data": { "delta": std::mem::take(&mut word) } }),
            ));
        }
        word.push(ch);
    }
    if !word.is_empty() {
        beats.push((28, json!({ "event": "text", "data": { "delta": word } })));
    }
    if !roster.is_empty() {
        let rows: Vec<Value> = roster
            .iter()
            .take(5)
            .map(|(n, t, p)| {
                json!([
                    n,
                    t.clone().unwrap_or_default(),
                    p.clone().unwrap_or_default()
                ])
            })
            .collect();
        let total = rows.len();
        beats.push((
            250,
            json!({ "event": "block", "data": {
                "type": "table", "id": "t1", "title": "The roster it would read (a sample table)",
                "columns": [{ "key": "name", "label": "Player" }, { "key": "team", "label": "Team" }, { "key": "pos", "label": "Pos" }],
                // The demo has no AI desk to send the rest to: the table is whole.
                "rows": rows, "total_rows": total,
            }}),
        ));
    }
    beats.push((200, json!({ "event": "done", "data": { "outcome": "ok", "cost_usd": 0, "duration_ms": 0, "spend": null } })));
    beats
}

// ---------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct NewChat {
    id: i64,
}

pub(crate) async fn run(cx: &Cx, rest: &str) {
    let (follow, question) = match parse(rest) {
        Ok(x) => x,
        Err(e) => return cx.print(vec![err("dime", e)]),
    };
    let cwd = path_text(&cx.cwd());
    let team = cx.cwd_team();
    // What the shell read of the cwd's team, when it has (it may still be reading).
    let week = cx.read_week();
    let day = cx.st(|s| s.cwd_day_index());
    let label = week
        .as_ref()
        .map(|w| format!("{cwd} · {}", w.label))
        .unwrap_or_else(|| cwd.clone());
    let here = week.as_ref().and_then(|w| match day {
        Some(d) => w
            .days
            .iter()
            .find(|x| x.index == d)
            .and_then(|x| x.dime.clone()),
        None => w.dime.clone(),
    });
    let (demo, signed_in, user, page, origin, clock) = cx.st(|s| {
        let page = s
            .page
            .as_ref()
            .map(|p| p.dime.clone().unwrap_or_else(|| p.label.clone()));
        (
            s.demo,
            s.signed_in,
            s.user.clone(),
            page,
            s.origin.clone(),
            Clock {
                offset_min: s.tz_offset,
                name: s.tz_name.clone(),
            },
        )
    });
    let place = place_text(&cwd, here.as_deref(), page.as_deref());
    let run = RefCell::new(Run::new(follow, label.clone(), demo));
    let show = || {
        let (doc, settled) = render_live(&run.borrow(), &origin, &clock);
        // The cat plays until the first word of the answer: from there on it is the words that move.
        let waits = run.borrow().unanswered();
        cx.live_for(doc, settled, waits.then_some(PATIENCE_MS));
    };
    let land = || {
        if matches!(run.borrow().phase, Phase::Failed | Phase::Cut) {
            cx.fail();
        }
        cx.land(render(&run.borrow(), &origin, &clock))
    };
    let stop = |r: &mut Run| {
        r.phase = Phase::Stopped;
        r.status = None;
    };
    cx.on_interrupt(Interrupt::Soft(None));
    show();

    if demo {
        let roster: Vec<(String, Option<String>, Option<String>)> = week
            .as_ref()
            .map(|w| {
                w.players
                    .iter()
                    .filter(|p| p.r#where == Where::Roster)
                    .map(|p| (p.name.clone(), p.team.clone(), p.pos.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (after, event) in demo_beats(&label, &roster) {
            if cx.or_stop(cx.sleep(after)).await.is_none() {
                stop(&mut run.borrow_mut());
                break;
            }
            run.borrow_mut().event(&event);
            show();
        }
        return land();
    }
    if !signed_in {
        {
            let mut r = run.borrow_mut();
            r.phase = Phase::Failed;
            r.status = None;
            r.error = Some("sign in to ask Dime".into());
        }
        return land();
    }

    // Which chat `-c` follows: the account's last from this team (or from `~`).
    let key = format!(
        "{}:{}",
        user.as_deref().unwrap_or("nobody"),
        team.as_ref()
            .map(|t| t.id.to_string())
            .unwrap_or_else(|| "~".into())
    );
    let mut chat = if follow {
        cx.st(|s| s.dime_last.get(&key).copied())
    } else {
        None
    };
    if follow && chat.is_none() {
        run.borrow_mut().note = Some("no earlier chat from here, so this starts one".into());
        show();
    }
    if chat.is_none() {
        match cx
            .or_stop(
                cx.get::<NewChat>("dime_new", json!({ "teamId": team.as_ref().map(|t| t.id) })),
            )
            .await
        {
            None => {
                stop(&mut run.borrow_mut());
                return land();
            }
            Some(Err(f)) => {
                let mut r = run.borrow_mut();
                r.phase = Phase::Failed;
                r.status = None;
                r.error = Some(f.message);
                drop(r);
                return land();
            }
            Some(Ok(c)) => chat = Some(c.id),
        }
    }
    let Some(chat) = chat else { return };
    run.borrow_mut().conversation = Some(chat);
    if cx.stopped() {
        // ⌃C before the question went: nothing was asked, and -c keeps following the chat it had.
        stop(&mut run.borrow_mut());
        return land();
    }
    let stream = cx.stream();
    cx.on_interrupt(Interrupt::Soft(Some((
        "dime_stop",
        json!({ "stream": stream }),
    ))));
    let call = cx.call_fut(
        "dime_turn",
        json!({ "conversationId": chat, "question": question, "place": place, "stream": stream }),
    );
    let remember = |id: Option<i64>| {
        cx.st_mut(|s| {
            match id {
                Some(id) => s.dime_last.insert(key.clone(), id),
                None => s.dime_last.remove(&key),
            };
            s.persist();
        })
    };
    let ended = cx
        .read_stream(stream, call, |e| {
            // ⌃C stops the reading, not the record of where the question went: the server keeps
            // the turn, so -c still follows the chat that took it.
            match e["event"].as_str() {
                Some("_sent") => run.borrow_mut().asked = true,
                // A chat becomes the one -c follows once it holds a question: a refused one never does.
                Some("_open") => {
                    remember(Some(chat));
                    run.borrow_mut().taken = true;
                }
                _ if cx.stopped() => {}
                _ => run.borrow_mut().event(&e),
            }
            if !cx.stopped() {
                show();
            }
        })
        .await;
    // A cut stream is the host's word that the server took the turn, with or without its events
    // (and whether or not ⌃C came first): the chat holds the question, so -c follows it.
    if matches!(&ended, Err(f) if f.cut) && !run.borrow().taken {
        remember(Some(chat));
        let mut r = run.borrow_mut();
        r.asked = true;
        r.taken = true;
    }
    if cx.stopped() && ended.is_ok() && !run.borrow().taken {
        // Nobody knows yet whether the server took it. Its word may still come (the host's request
        // is on its way), and then the chat holds the question all the same.
        let was = cx.st(|s| s.dime_last.get(&key).copied());
        cx.let_go(
            stream,
            LetGo {
                key: key.clone(),
                chat,
                was,
            },
        );
    }
    {
        let mut r = run.borrow_mut();
        if cx.stopped() {
            r.phase = Phase::Stopped;
            r.status = None;
        } else if let Err(f) = ended {
            r.status = None;
            if f.cut {
                // The server took the turn and finishes it: it lands on the AI desk.
                r.phase = Phase::Cut;
            } else {
                let mut message = f.message;
                if f.code == "AI_CONVERSATION_NOT_FOUND" {
                    // Deleted on the AI desk: -c forgets it (unless a newer chat took its place meanwhile).
                    if cx.st(|s| s.dime_last.get(&key).copied()) == Some(chat) {
                        drop(r);
                        remember(None);
                        r = run.borrow_mut();
                    }
                    message = "that chat is gone (deleted on the AI desk): dime without -c starts a new one".into();
                }
                r.phase = Phase::Failed;
                r.error = Some(message);
            }
        } else if r.live() {
            // The stream ended with no word of the end: the server finishes the turn on its own.
            r.phase = Phase::Cut;
            r.status = None;
        }
    }
    cx.tell("dime_settle", json!({ "conversationId": chat }));
    land();
    let chips = {
        let r = run.borrow();
        if r.phase == Phase::Done {
            proposed(&r)
        } else {
            vec![]
        }
    };
    writes::ask_chips(cx, &chips).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks() {
        assert_eq!(
            parse("-c \"what about tomorrow\""),
            Ok((true, "what about tomorrow".into()))
        );
        assert_eq!(
            parse("is wemby playing"),
            Ok((false, "is wemby playing".into()))
        );
        assert!(parse("-c").is_err());
        assert!(parse("-cx").is_ok_and(|(f, q)| !f && q == "-cx"));
    }

    #[test]
    fn places_are_cut() {
        let p = place_text(
            "/paint-beasts",
            Some("Paint Beasts,  week 4"),
            Some("Week · Paint Beasts"),
        );
        assert_eq!(p, "the terminal pane at /paint-beasts (Paint Beasts, week 4); the page behind it is Week · Paint Beasts");
        assert_eq!(
            place_text("/", Some(&"é".repeat(400)), None)
                .chars()
                .count(),
            PLACE_MAX
        );
    }

    #[test]
    fn marks() {
        assert_eq!(
            spans("run `dime -c` for **more**, ok"),
            vec![
                Span::Plain("run ".into()),
                Span::Code("dime -c".into()),
                Span::Plain(" for ".into()),
                Span::Bold("more".into()),
                Span::Plain(", ok".into()),
            ]
        );
        assert_eq!(
            spans("a ` lone tick"),
            vec![Span::Plain("a ` lone tick".into())]
        );
        // Bold read in pieces draws its text the same before and after it closes.
        assert_eq!(
            spans("so **Wemby is the pick"),
            vec![
                Span::Plain("so ".into()),
                Span::Bold("Wemby is the pick".into())
            ]
        );
        assert_eq!(
            spans("so **Wemby is the pick** tonight"),
            vec![
                Span::Plain("so ".into()),
                Span::Bold("Wemby is the pick".into()),
                Span::Plain(" tonight".into())
            ]
        );
        assert_eq!(spans("5 * 2 **"), vec![Span::Plain("5 * 2 **".into())]);
        assert_eq!(
            paragraphs("one\ntwo\n\n\nthree\n"),
            vec!["one two", "three"]
        );
    }

    #[test]
    fn events_build_a_run() {
        let mut r = Run::new(false, "/week".into(), false);
        r.event(&json!({ "event": "status", "data": { "text": "Reading your matchup", "kind": "tool", "tool": "get_matchup" } }));
        r.event(&json!({ "event": "text", "data": { "delta": "Wemby " } }));
        r.event(&json!({ "event": "text", "data": { "delta": "plays." } }));
        r.event(&json!({ "event": "done", "data": { "outcome": "ok", "cost_usd": 0.0123, "duration_ms": 4200, "spend": { "month_usd": 3.5, "cap_usd": 40 } } }));
        assert_eq!(r.items.len(), 2);
        assert_eq!(r.items[1], Item::Text("Wemby plays.".into()));
        assert_eq!(r.phase, Phase::Done);
        assert_eq!(
            cost(r.done.as_ref().unwrap()),
            "$0.012 · 4.2 s · $3.50 of $40.00 this month"
        );
    }

    #[test]
    fn clock() {
        let et = Clock {
            offset_min: -300,
            name: "ET".into(),
        };
        assert_eq!(et.weekday_time("2026-12-23T00:30:00Z"), "Tue 7:30 PM ET");
        assert_eq!(
            et.weekday_time("2026-12-22T17:05:00.123+00:00"),
            "Tue 12:05 PM ET"
        );
        assert_eq!(
            Clock::default().weekday_time("1970-01-01T00:00:00Z"),
            "Thu 12:00 AM"
        );
    }

    #[test]
    fn demo_has_its_beats() {
        let beats = demo_beats(
            "/paint-beasts",
            &[(
                "Victor Wembanyama".into(),
                Some("SAS".into()),
                Some("C".into()),
            )],
        );
        let mut r = Run::new(false, "x".into(), true);
        for (_, e) in &beats {
            r.event(e);
        }
        assert_eq!(r.phase, Phase::Done);
        assert!(matches!(r.items.last(), Some(Item::Block(_))));
        let text: String = r
            .items
            .iter()
            .filter_map(|i| {
                if let Item::Text(t) = i {
                    Some(t.clone())
                } else {
                    None
                }
            })
            .collect();
        assert!(text.contains("(here, /paint-beasts)") && text.ends_with("saved on the AI desk."));
    }
}
