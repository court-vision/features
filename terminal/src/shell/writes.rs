//! The writes: `auto`, `swap`, `start`, `bench`, `ir`, `add`, `drop`, `cancel`, `protect`. A write names its
//! players here (names, quoted names, macros), has the app plan it against your team as it stands, prints what it will
//! do, then asks `Send to ESPN? [y/N]` on the line below: `y` sends, anything else (Enter alone
//! too) sends nothing. `-y` / `--yes` sends without asking, `--dry` only prints. Never the Week
//! desk's tray (James, 2026-12-20).

use ratatui::style::Style;
use serde_json::json;

use super::cmds::{macro_picks_in, many_doc, num, read_team, signed};
use super::data::{
    LockPlan, MovesPlan, PickupsRead, Plan, PlanMove, PlanPlayer, Sent, ShellPlayer, TeamWeek,
};
use super::paths::{fold, match_players, parse_macro, Macro, ShellTeam, Where, BENCH, CLAIM};
use super::print::{acc, bold, dim, down, err, mid, note, plain, up, warn, Block, Doc, Seg, Table};
use super::{team, Cx, Interrupt};
use crate::generated::api::{
    OpAdd, OpAuto, OpCancel, OpChip, OpMove, OpOne, OpProtect, OpSwap, TerminalPlanReqOp as Op,
};

// ---------------------------------------------------------------------------
// A write's line
// ---------------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
pub struct Flags {
    /// `-y` / `--yes`: send without asking.
    pub yes: bool,
    /// `--dry`: say what it would do, send nothing.
    pub dry: bool,
    /// `add … --bench`: a scheduled pickup joins the bench of a full lineup, and nobody sits for him.
    pub bench: bool,
    /// `add … --claim`: a pickup that claims him off waivers, for the day they end.
    pub claim: bool,
}

/// One thing named on the line: a macro, or a run of words a name (or two) is in.
#[derive(Debug, Clone, PartialEq)]
pub enum Segment {
    Macro(Macro),
    Words(Vec<String>),
}

#[derive(Debug, Default, PartialEq)]
pub struct WriteLine {
    pub flags: Flags,
    /// Unknown flags and macros, for an error.
    pub unknown: Vec<String>,
    /// What it names before `drop` (all of it, for a command with no `drop`).
    pub main: Vec<Segment>,
    /// `add X drop Y`: what it names after `drop`; None when there is no `drop`.
    pub drop: Option<Vec<Segment>>,
}

/// A write command's words (the shell's, quotes already off): flags out, macros apart, a quoted
/// name kept whole, the rest in runs. For an `add`, `drop` splits `add X drop Y`, and `--bench` and
/// `--claim` are flags.
pub fn parse_line(words: &[String], add: bool) -> WriteLine {
    let mut line = WriteLine::default();
    let mut in_drop = false;
    for w in words {
        let into = if in_drop {
            line.drop.get_or_insert_with(Vec::new)
        } else {
            &mut line.main
        };
        if w == "-y" || w == "--yes" {
            line.flags.yes = true;
        } else if w == "--dry" {
            line.flags.dry = true;
        } else if add && w == BENCH {
            line.flags.bench = true;
        } else if add && w == CLAIM {
            line.flags.claim = true;
        } else if w.starts_with('-') && w.len() > 1 {
            line.unknown.push(w.clone());
        } else if add && !in_drop && fold(w) == "drop" {
            in_drop = true;
            line.drop = Some(vec![]);
        } else if w.starts_with('@') {
            match parse_macro(w) {
                Some(m) => into.push(Segment::Macro(m)),
                None => line.unknown.push(w.clone()),
            }
        } else {
            // A quoted name (one word with a space in it) stands alone.
            let spaced = w.contains(char::is_whitespace);
            match into.last_mut() {
                Some(Segment::Words(run))
                    if !spaced && !run.iter().any(|x| x.contains(char::is_whitespace)) =>
                {
                    run.push(w.clone())
                }
                _ => into.push(Segment::Words(vec![w.clone()])),
            }
        }
    }
    line
}

/// Why a name named nobody, or several.
#[derive(Debug, Clone, PartialEq)]
pub struct Miss {
    pub error: String,
    pub many: Vec<ShellPlayer>,
}

impl Miss {
    fn new(error: impl Into<String>) -> Self {
        Miss {
            error: error.into(),
            many: vec![],
        }
    }
}

/// The id a write names him by.
fn id(p: &ShellPlayer) -> Result<i64, Miss> {
    p.espn_id
        .ok_or_else(|| Miss::new(format!("ESPN has no id for {}", p.name)))
}

/// The player a name names in `pool`: the same name, or the only match.
pub fn name_one(pool: &[ShellPlayer], q: &str, whose: &str) -> Result<ShellPlayer, Miss> {
    let hits = match_players(pool, q);
    match hits.first() {
        None => Err(Miss::new(format!("no {whose} named \"{q}\""))),
        Some(h) if hits.len() == 1 || fold(&h.name) == fold(q.trim()) => Ok((*h).clone()),
        Some(_) => Err(Miss {
            error: format!("\"{q}\" could be {} players: ⇥ picks one", hits.len()),
            many: hits.into_iter().cloned().collect(),
        }),
    }
}

/// A run of words as two players of `pool`: the one way to split it so each side names one
/// ("josh giddey cade cunningham", "maxey white"), the split where both are whole names winning a tie.
pub fn split_two(
    words: &[String],
    pool: &[ShellPlayer],
    whose: &str,
) -> Result<[ShellPlayer; 2], Miss> {
    if words.len() < 2 {
        return Err(Miss::new("name two players"));
    }
    let mut fits: Vec<([ShellPlayer; 2], u8)> = vec![];
    // A split where one side names one player and the other could be several says which to finish.
    let mut unsure: Option<Miss> = None;
    for k in 1..words.len() {
        let left = words[..k].join(" ");
        let right = words[k..].join(" ");
        let a = name_one(pool, &left, whose);
        let b = name_one(pool, &right, whose);
        if a.is_ok() != b.is_ok() && unsure.is_none() {
            let miss = a.as_ref().err().or(b.as_ref().err()).cloned();
            unsure = miss.filter(|m| !m.many.is_empty());
        }
        let (Ok(a), Ok(b)) = (a, b) else { continue };
        if a.espn_id == b.espn_id && a.name == b.name {
            continue;
        }
        let whole =
            u8::from(fold(&a.name) == fold(&left)) + u8::from(fold(&b.name) == fold(&right));
        fits.push(([a, b], whole));
    }
    let joined = words.join(" ");
    let Some(best) = fits.iter().map(|f| f.1).max() else {
        return Err(unsure
            .unwrap_or_else(|| Miss::new(format!("couldn't find two players in \"{joined}\""))));
    };
    let mut top: Vec<[ShellPlayer; 2]> = fits
        .into_iter()
        .filter(|f| f.1 == best)
        .map(|f| f.0)
        .collect();
    if top.len() > 1 {
        return Err(Miss::new(format!(
            "\"{joined}\" splits more than one way: put each name in quotes"
        )));
    }
    Ok(top.remove(0))
}

// ---------------------------------------------------------------------------
// Naming the players, against the team's week
// ---------------------------------------------------------------------------

fn pool(w: &TeamWeek, r#where: Where) -> Vec<ShellPlayer> {
    w.players
        .iter()
        .filter(|p| p.place() == r#where)
        .cloned()
        .collect()
}

/// Where a write acts: its team and day folder, fixed when it started.
#[derive(Clone, Copy)]
struct At<'a> {
    team: &'a ShellTeam,
    day: Option<usize>,
}

/// The one player a macro names from `among`, in the write's own team and day.
async fn macro_one(
    cx: &Cx,
    at: At<'_>,
    m: &Macro,
    among: &[ShellPlayer],
    whose: &str,
) -> Result<ShellPlayer, Miss> {
    let picks = macro_picks_in(cx, m, at.team, at.day)
        .await
        .map_err(Miss::new)?;
    let mine: Vec<ShellPlayer> = picks
        .players()
        .iter()
        .filter(|p| among.iter().any(|x| x.espn_id == p.player.espn_id))
        .map(|p| p.player.clone())
        .collect();
    match mine.len() {
        0 if picks.players().is_empty() => Err(Miss::new(format!(
            "{} names nobody: {}",
            m.word,
            picks.about()
        ))),
        0 => Err(Miss::new(format!("{} names no {whose}", m.word))),
        1 => Ok(mine[0].clone()),
        n => Err(Miss {
            error: format!("{} names {n} players: ⇥ walks them, or name one", m.word),
            many: mine,
        }),
    }
}

/// `count` players from what the line names: one segment each, or one run of words split in two.
async fn pick(
    cx: &Cx,
    at: At<'_>,
    segs: &[Segment],
    count: usize,
    among: &[ShellPlayer],
    whose: &str,
) -> Result<Vec<ShellPlayer>, Miss> {
    let n = if count == 2 {
        "two players"
    } else {
        "a player"
    };
    if segs.is_empty() {
        return Err(Miss::new(format!("name {n}")));
    }
    if count == 2 && segs.len() == 1 {
        if let Segment::Words(w) = &segs[0] {
            return split_two(w, among, whose).map(|p| p.to_vec());
        }
    }
    if segs.len() != count {
        return Err(Miss::new(format!(
            "name {n}{}",
            if count == 1 { ", one only" } else { "" }
        )));
    }
    let mut out = vec![];
    for seg in segs {
        out.push(match seg {
            Segment::Macro(m) => macro_one(cx, at, m, among, whose).await?,
            Segment::Words(w) => name_one(among, &w.join(" "), whose)?,
        });
    }
    if count == 2 && out[0].espn_id == out[1].espn_id {
        return Err(Miss::new("name two different players"));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// One write: named, planned, asked, sent
// ---------------------------------------------------------------------------

pub(crate) async fn run(cx: &Cx, cmd: &str, words: &[String]) {
    write(cx, cmd, words, None).await;
}

/// `mv <player> UT`: into that very spot, where `start` takes the first he can play.
pub(crate) async fn into_spot(cx: &Cx, words: &[String], spot: &str) {
    write(cx, "mv", words, Some(spot)).await;
}

async fn write(cx: &Cx, cmd: &str, words: &[String], spot: Option<&str>) {
    let line = parse_line(words, cmd == "add");
    if let Some(u) = line.unknown.first() {
        let why = if u.starts_with('@') {
            format!("no macro {u}: macros lists them")
        } else {
            let own = match cmd {
                "add" => format!("{BENCH}, {CLAIM}, "),
                _ => String::new(),
            };
            format!("no flag {u}: the flags are {own}-y, --yes and --dry")
        };
        return cx.print(vec![err(cmd, why)]);
    }
    cx.teams().await;
    cx.live(vec![]);
    if let Some(why) = cx.teams_failed() {
        return cx.print(vec![err(cmd, why)]);
    }
    let Some(team) = cx.cwd_team() else {
        return cx.print(vec![err(
            cmd,
            "cd into one of your teams first: cd ~/<team>",
        )]);
    };
    // The day folder the command started in, found in the week once it is read (a weekday taken
    // on trust until then): a day the week doesn't have is refused, never planned as today.
    let asked = cx.cwd();
    let Some(mut week) = read_team(cx, &team, cmd).await else {
        return;
    };
    let mut day = match cx.day_at(&week, &asked) {
        Ok(d) => d,
        Err(e) => return cx.print(vec![err(cmd, format!("{} has {e}", team.slug))]),
    };
    // Macros on the line are asked of this team and day, not wherever the prompt is by then.
    let at = At { team: &team, day };
    let mine = pool(&week, Where::Roster);
    let whose = "player of yours";
    let op: Result<Op, Miss> = match cmd {
        "swap" => pick(cx, at, &line.main, 2, &mine, whose)
            .await
            .and_then(|p| {
                Ok(Op::Swap(OpSwap {
                    a: id(&p[0])?,
                    b: id(&p[1])?,
                }))
            }),
        "auto" => {
            let word = match &line.main[..] {
                [] => None,
                [Segment::Words(w)] if w.len() == 1 => Some(w[0].clone()),
                _ => {
                    return failed(
                        cx,
                        cmd,
                        Miss::new("a day or week: help auto says what it takes"),
                    )
                }
            };
            let week = word.as_deref().is_some_and(|w| fold(w) == "week");
            if let Some(w) = word.filter(|_| !week) {
                match team::day_of(cx, cmd, &team, Some(&w)).await {
                    Ok(named) => day = named.map(|d| d.index),
                    Err(()) => return,
                }
            }
            Ok(Op::Auto(OpAuto { week: Some(week) }))
        }
        "cancel" => waiting(cx, &team, &line.main)
            .await
            .map(|pickup| Op::Cancel(OpCancel { pickup })),
        "start" | "bench" | "ir" => pick(cx, at, &line.main, 1, &mine, whose)
            .await
            .and_then(|p| Ok(OpOne { p: id(&p[0])? }))
            .map(match cmd {
                "start" => Op::Start,
                "bench" => Op::Bench,
                _ => Op::Ir,
            }),
        "mv" => pick(cx, at, &line.main, 1, &mine, whose)
            .await
            .and_then(|p| {
                Ok(Op::Move(OpMove {
                    p: id(&p[0])?,
                    slot: spot.unwrap_or_default().into(),
                }))
            }),
        "protect" | "unprotect" => pick(cx, at, &line.main, 1, &mine, whose)
            .await
            .and_then(|p| Ok(OpProtect { p: id(&p[0])? }))
            .map(match cmd {
                "protect" => Op::Protect,
                _ => Op::Unprotect,
            }),
        "drop" => pick(cx, at, &line.main, 1, &mine, whose)
            .await
            .and_then(|p| Ok(Op::Drop(OpOne { p: id(&p[0])? }))),
        _ => {
            // An add names a free agent: they are read the first time one is named.
            let mut fa = pick(cx, at, &line.main, 1, &pool(&week, Where::Fa), "free agent").await;
            if matches!(&fa, Err(m) if m.many.is_empty()) && !week.market_ready {
                cx.wait("reading free agents…");
                match cx.market(team.id).await {
                    Ok(w) => week = w,
                    Err(e) => return cx.land(vec![err(cmd, e)]),
                }
                cx.live(vec![]);
                fa = pick(cx, at, &line.main, 1, &pool(&week, Where::Fa), "free agent").await;
            }
            match (fa, &line.drop) {
                (Err(m), _) => Err(m),
                (Ok(_), Some(d)) if d.is_empty() => {
                    Err(Miss::new("drop who? add <free agent> drop <player>"))
                }
                (Ok(f), Some(d)) => pick(cx, at, d, 1, &mine, whose).await.and_then(|o| {
                    Ok(Op::Add(OpAdd {
                        fa: id(&f[0])?,
                        drop: Some(id(&o[0])?),
                        bench: Some(line.flags.bench),
                        claim: Some(line.flags.claim),
                    }))
                }),
                (Ok(f), None) => id(&f[0]).map(|fa| {
                    Op::Add(OpAdd {
                        fa,
                        drop: None,
                        bench: Some(line.flags.bench),
                        claim: Some(line.flags.claim),
                    })
                }),
            }
        }
    };
    let op = match op {
        Ok(op) => op,
        Err(m) => return failed(cx, cmd, m),
    };
    cx.wait("planning…");
    let plan = match cx
        .get::<Plan>("plan", json!({ "teamId": team.id, "day": day, "op": op }))
        .await
    {
        Ok(p) => p,
        Err(f) => return cx.land(vec![err(cmd, f.message)]),
    };
    let mut doc = plan_doc(cx, &plan);
    if let (true, Plan::Moves(p)) = (cmd == "add", &plan) {
        if p.choice && !p.benched {
            doc.push(note(format!(
                "add {BENCH} … puts him on your bench instead"
            )));
        }
        if let Some(c) = p.claim.as_ref().filter(|c| !c.on) {
            doc.push(note(format!("add {CLAIM} … claims him for {}", c.until)));
        }
    }
    cx.land(doc);
    confirm(cx, &team, &plan, &line.flags).await;
}

/// Under a plan just printed: `Send to ESPN? [y/N]`, and the send on a `y`. `-y` sends without
/// asking and `--dry` sends nothing; a line run on its own, with nobody to ask, sends nothing. A
/// plan not sent is let go of. False when the answer was ⌃C.
async fn confirm(cx: &Cx, team: &ShellTeam, plan: &Plan, flags: &Flags) -> bool {
    // A pickup called off and the roster lock are between you and Court Vision: ESPN has neither, but for a
    // waiver claim that is in, and the send says that it is taken back.
    let (ask, done) = match plan.kind() {
        "cancel" => ("  Call it off? ", "✓ done"),
        "protect" => ("  Protect him? ", "✓ done"),
        "unprotect" => ("  Lift it? ", "✓ done"),
        _ => ("  Send to ESPN? ", "✓ sent"),
    };
    if flags.dry {
        cx.tell("forget", json!({ "id": plan.id(), "teamId": team.id }));
        cx.print(vec![note("--dry · nothing sent")]);
        return true;
    }
    if flags.yes {
        cx.print(vec![Block::Line(vec![
            plain(ask),
            dim("[y/N] "),
            plain("-y"),
        ])]);
    } else if cx.batch() {
        cx.tell("forget", json!({ "id": plan.id(), "teamId": team.id }));
        cx.fail();
        cx.print(vec![note(
            "not sent · nobody to ask here: -y sends without asking",
        )]);
        return true;
    } else {
        let answer = cx.ask(vec![plain(ask), dim("[y/N] ")]).await;
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            cx.tell("forget", json!({ "id": plan.id(), "teamId": team.id }));
            cx.fail();
            cx.print(vec![note("not sent")]);
            return answer != "^C";
        }
    }
    send(cx, team, plan.id(), done).await;
    true
}

// ---------------------------------------------------------------------------
// The moves Dime proposed, asked when its answer ends
// ---------------------------------------------------------------------------

/// A move Dime proposed in an answer (a chip the terminal can send: an add / drop, a scheduled
/// pickup, a day's lineup).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Proposed {
    pub proposal: i64,
    pub team: i64,
    pub summary: String,
}

/// After Dime's answer, each move it proposed in turn: planned as the terminal's own write (the
/// server checks the chip again and plans it on the team as ESPN holds it), printed, and asked
/// `Send to ESPN? [y/N]` (James, 2026-12-23). A chip sent, dismissed or expired since, or one the
/// team can't take now, is refused with why, and the next is asked. ⌃C at a question leaves the
/// rest unasked, as `n` leaves that one: they wait on the AI desk. A send marks the chip sent there.
pub(crate) async fn ask_chips(cx: &Cx, chips: &[Proposed]) {
    let k = chips.len();
    if k == 0 {
        return;
    }
    if cx.batch() {
        let what = if k == 1 {
            "1 move".into()
        } else {
            format!("{k} moves")
        };
        return cx.print(vec![note(format!(
            "Dime proposed {what}: nobody to ask here, so they wait on the AI desk"
        ))]);
    }
    let teams = cx.teams().await;
    for (i, c) in chips.iter().enumerate() {
        // A send before holds ⌃C for itself; each plan is asked with ⌃C ending the job again.
        cx.on_interrupt(Interrupt::Cancel);
        let head = if k > 1 {
            format!("  ◆ {} of {k} · ", i + 1)
        } else {
            "  ◆ ".into()
        };
        cx.print(vec![Block::Line(vec![acc(head), bold(c.summary.clone())])]);
        let Some(team) = teams.iter().find(|t| t.id == c.team) else {
            cx.print(vec![err(
                "dime",
                "that move's team isn't one of yours here: it waits on the AI desk",
            )]);
            continue;
        };
        cx.wait("planning…");
        let op = Op::Chip(OpChip {
            proposal: c.proposal,
            bench: Some(false), // as Dime proposed it: the plan below says who sits
        });
        let plan = match cx
            .get::<Plan>("plan", json!({ "teamId": team.id, "day": null, "op": op }))
            .await
        {
            Ok(p) => p,
            Err(f) => {
                cx.land(vec![err("dime", f.message)]);
                continue;
            }
        };
        cx.land(plan_doc(cx, &plan));
        if !confirm(cx, team, &plan, &Flags::default()).await {
            if i + 1 < k {
                cx.print(vec![note(
                    "the rest aren't asked: they wait on the AI desk",
                )]);
            }
            return;
        }
    }
}

/// The scheduled pickup a `cancel` names, by the player it is for.
async fn waiting(cx: &Cx, team: &ShellTeam, segs: &[Segment]) -> Result<i64, Miss> {
    cx.wait("reading the scheduled pickups…");
    let args = json!({ "teamId": team.id, "what": "pickups", "query": {} });
    let read = cx.get::<PickupsRead>("terminal", args).await;
    let rows = read.map_err(|f| Miss::new(f.message))?.waiting;
    if rows.is_empty() {
        return Err(Miss::new("no pickup is waiting: nothing to call off"));
    }
    let named = match segs {
        [Segment::Words(w)] => w.join(" "),
        [] => {
            let all: Vec<String> = rows
                .iter()
                .map(|r| format!("{} ({})", r.add.name, r.day))
                .collect();
            return Err(Miss::new(format!("which one? {}", all.join(", "))));
        }
        _ => return Err(Miss::new("name the player whose pickup it is")),
    };
    let mut pool: Vec<ShellPlayer> = vec![];
    for r in &rows {
        // The same player waited for twice is one name: his soonest goes.
        if !pool.iter().any(|p| p.name == r.add.name) {
            pool.push(ShellPlayer {
                name: r.add.name.clone(),
                team: r.team.clone(),
                pos: None,
                nba_id: r.add.nba_id,
                espn_id: r.add.espn_id,
                r#where: Where::Fa.word().into(),
            });
        }
    }
    let one = name_one(&pool, &named, "pickup waiting for a player")?;
    let row = rows.iter().find(|r| r.add.name == one.name);
    row.map(|r| r.id)
        .ok_or_else(|| Miss::new("no such pickup is waiting"))
}

fn failed(cx: &Cx, cmd: &str, m: Miss) {
    if m.many.is_empty() {
        cx.land(vec![err(cmd, m.error)]);
    } else {
        let mut doc = many_doc(cmd, "", &m.many);
        doc[0] = err(cmd, m.error);
        cx.land(doc);
    }
}

/// The send: ⌃C can't stop it once it is out.
async fn send(cx: &Cx, team: &ShellTeam, id: i64, done: &str) {
    cx.on_interrupt(Interrupt::Hold);
    cx.wait("sending…");
    // An answer says sent or not made; no answer (the call failed, or its answer didn't read)
    // says neither, and the plan may have gone out: the team's lineup on ESPN is the record.
    let sent = match cx
        .call("send", json!({ "id": id, "teamId": team.id }))
        .await
        .and_then(Sent::read)
    {
        Ok(s) => s,
        Err(f) => {
            cx.fail();
            return cx.land(vec![Block::Line(vec![
                plain("  "),
                warn("? not known"),
                dim(format!(
                    " · {} · look at {} on ESPN or the Week desk before running it again",
                    f.message, team.name
                )),
            ])]);
        }
    };
    let took = match sent.ms {
        1.. => format!(" · {:.1} s", sent.ms as f64 / 1000.0),
        // Refused before it went out.
        _ => String::new(),
    };
    let tail = format!(
        "{}{took}",
        if sent.message.is_empty() {
            String::new()
        } else {
            format!(" · {}", sent.message)
        }
    );
    let mark = if sent.ok {
        up(done)
    } else {
        cx.fail();
        down("✗ not made")
    };
    cx.land(vec![Block::Line(vec![plain("  "), mark, dim(tail)])]);
}

// ---------------------------------------------------------------------------
// What a plan prints
// ---------------------------------------------------------------------------

/// The plan, as the line above `Send to ESPN?`: what it moves, then what it does to the week.
pub(crate) fn plan_doc(cx: &Cx, plan: &Plan) -> Doc {
    match plan {
        Plan::Moves(p) => moves_doc(cx, p),
        Plan::Lock(p) => lock_doc(cx, p),
    }
}

/// "Paint Beasts · drop · made now"
fn plan_head(team: &str, what: String) -> Block {
    Block::Line(vec![plain("  "), bold(team), dim(format!(" · {what}"))])
}

fn lock_doc(cx: &Cx, p: &LockPlan) -> Doc {
    let what = match p.kind.as_str() {
        "protect" => "  nothing drops him, not Dime or a scheduled pickup, until you unprotect him",
        _ => "  can be dropped again",
    };
    let mut doc = vec![
        plan_head(&p.team, p.kind.clone()),
        Block::Para {
            segs: vec![cx.name(&p.add.who, Style::default()), dim(what)],
            indent: 2,
        },
    ];
    doc.extend(p.cancels.iter().map(|c| note(format!("calls off {c}"))));
    doc
}

fn moves_doc(cx: &Cx, p: &MovesPlan) -> Doc {
    let days = p.days.as_deref().unwrap_or_default();
    let what = match p.kind.as_str() {
        "lineup" if !days.is_empty() => match days.len() {
            1 => "lineup · 1 day".to_string(),
            n => format!("lineups · {n} days"),
        },
        "lineup" => format!("lineup · {}", p.day.clone().unwrap_or_default()),
        "cancel" => format!(
            "cancel the pickup for {}",
            p.day.clone().unwrap_or_default()
        ),
        "add" => {
            let verb = if p.drop.is_some() {
                "add and drop"
            } else {
                "add"
            };
            let when = if p.scheduled {
                format!("scheduled for {}", p.day.clone().unwrap_or_default())
            } else {
                "now".into()
            };
            format!("{verb} · {when}")
        }
        _ => match &p.leaves {
            Some(d) => format!("drop · made now: he plays out today and leaves from {d}"),
            None => "drop · made now".into(),
        },
    };
    let mut doc = vec![plan_head(&p.team, what)];
    let mut t = Table::plain();
    for d in days {
        // The day is said once, on its first move.
        for (i, m) in d.moves.iter().enumerate() {
            let day = if i == 0 { d.day.as_str() } else { "" };
            t = t.row([vec![vec![mid(day)]], move_row(cx, m)].concat());
        }
    }
    if p.kind == "cancel" {
        let rows = [(&p.add, "isn't picked up"), (&p.drop, "stays")];
        for (who, what) in rows {
            let Some(who) = who else { continue };
            t = t.row(vec![
                vec![cx.name(&who.who, Style::default())],
                vec![dim(what)],
            ]);
        }
        doc.push(Block::Table(t));
        return doc;
    }
    if p.kind == "lineup" {
        for m in &p.moves {
            t = t.row(move_row(cx, m));
        }
    } else {
        if let Some(a) = &p.add {
            let games = p.games.map(|g| {
                format!(
                    "{g} game{} {}",
                    if g == 1 { "" } else { "s" },
                    p.lands
                        .as_ref()
                        .map(|l| format!("from {l}"))
                        .unwrap_or_else(|| "left".into())
                )
            });
            t = t.row(vec![
                vec![up("+")],
                vec![cx.name(&a.who, Style::default())],
                vec![dim(a.team.clone().unwrap_or_default())],
                vec![dim(games.unwrap_or_default())],
            ]);
        }
        if let Some(d) = &p.drop {
            t = t.row(vec![
                vec![down("−")],
                vec![cx.name(&d.who, Style::default())],
                vec![dim(d.team.clone().unwrap_or_default())],
                vec![dim(value_text(d))],
            ]);
        }
    }
    doc.push(Block::Table(t));
    if let Some(timing) = &p.timing {
        doc.push(note(timing.clone()));
    }
    doc.extend(claim_lines(cx, p));
    if let Some(line) = start_line(cx, p) {
        doc.push(line);
    }
    doc.push(gain_line(p.gain));
    if let Some(c) = &p.carries {
        doc.push(note(format!(
            "ESPN carries it into {c}, until a day there has its own lineup"
        )));
    }
    if let Some(left) = p.adds_left {
        doc.push(note(format!("uses 1 of the {left} adds left this matchup")));
    }
    doc
}

/// What a claim on him costs, or what waiting for him to clear can.
fn claim_lines(cx: &Cx, p: &MovesPlan) -> Vec<Block> {
    let Some(claim) = &p.claim else { return vec![] };
    if !claim.on {
        return vec![note(format!(
            "he's on waivers until {}: a team that claims him gets him first",
            claim.until
        ))];
    }
    let mut doc = vec![note(
        "win him and your team goes to the back of the waiver order",
    )];
    if let Some(d) = &p.drop {
        doc.push(Block::Para {
            segs: vec![
                cx.name(&d.who, Style::default()),
                dim(" goes only if you win him"),
            ],
            indent: 2,
        });
    }
    doc
}

/// How a scheduled pickup joins a full lineup: over whom he starts, or that he joins the bench.
fn start_line(cx: &Cx, p: &MovesPlan) -> Option<Block> {
    let segs = match (&p.over, p.choice, p.benched) {
        (_, true, true) => vec![dim("he joins your bench, and nobody sits for him")],
        (_, false, true) => vec![dim("he joins your bench: that day's lineup has no spot for him")],
        (Some(o), true, false) => vec![
            dim("he starts over "),
            cx.name(&o.who, Style::default()),
            dim(", who has no game that day and stays on your bench until you or auto-lineup move him back"),
        ],
        (None, true, false) => vec![dim("he starts: the others shift to make room")],
        (_, false, false) => return None,
    };
    Some(Block::Para { segs, indent: 2 })
}

fn move_row(cx: &Cx, m: &PlanMove) -> Vec<Vec<Seg>> {
    let mark = match m.role.as_str() {
        "start" => up("↑"),
        "bench" => down("↓"),
        _ => mid("→"),
    };
    let last = match (&m.status, m.has_game) {
        (Some(s), _) => warn(s.clone()),
        (None, true) => dim(format!("{} proj", num(m.proj, 1))),
        (None, false) => dim("·"),
    };
    vec![
        vec![mark],
        vec![cx.name(&m.who, Style::default())],
        vec![mid(format!("{} → {}", m.from, m.to))],
        vec![dim(m.game.clone().unwrap_or_default())],
        vec![last],
    ]
}

/// "ROS 31.2 a game", or his average where he has no rest-of-season value.
fn value_text(p: &PlanPlayer) -> String {
    match p.ros {
        Some(r) => format!("ROS {} a game", num(Some(r), 1)),
        None => format!("{} a game", num(p.avg, 1)),
    }
}

fn gain_line(gain: Option<f64>) -> Block {
    let g = gain.unwrap_or(0.0);
    if g.abs() < 0.05 {
        return note("no change to your week's projection");
    }
    let n = if g > 0.0 {
        up(signed(g))
    } else {
        down(signed(g))
    };
    Block::Line(vec![plain("  "), n, dim(" to your week, as projected")])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, id: i64) -> ShellPlayer {
        ShellPlayer {
            name: name.into(),
            team: None,
            pos: None,
            nba_id: None,
            espn_id: Some(id),
            r#where: Where::Roster.word().into(),
        }
    }

    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn lines_split() {
        let l = parse_line(&words("josh giddey drop @worst -y"), true);
        assert!(l.flags.yes && !l.flags.dry);
        assert_eq!(l.main, vec![Segment::Words(words("josh giddey"))]);
        assert!(matches!(l.drop.as_deref(), Some([Segment::Macro(m)]) if m.name == "worst"));
        let l = parse_line(
            &["Victor Wembanyama".to_string(), "maxey".to_string()],
            false,
        );
        assert_eq!(
            l.main,
            vec![
                Segment::Words(vec!["Victor Wembanyama".into()]),
                Segment::Words(vec!["maxey".into()])
            ]
        );
        assert_eq!(
            parse_line(&words("x --now @nope"), false).unknown,
            vec!["--now", "@nope"]
        );
    }

    #[test]
    fn names_split_in_two() {
        let pool = vec![
            p("Victor Wembanyama", 1),
            p("Tyrese Maxey", 2),
            p("Derrick White", 3),
            p("Coby White", 4),
        ];
        for line in ["wembanyama maxey", "wemby maxey"] {
            let two = split_two(&words(line), &pool, "player").unwrap();
            assert_eq!((two[0].espn_id, two[1].espn_id), (Some(1), Some(2)));
        }
        let miss = split_two(&words("maxey white"), &pool, "player").unwrap_err();
        assert_eq!(miss.many.len(), 2, "which White: {miss:?}");
        assert!(name_one(&pool, "derrick white", "player").is_ok());
    }
}
