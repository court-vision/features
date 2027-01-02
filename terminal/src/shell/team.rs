//! A team day to day: `today`, `matchup`, `roster`, `fa`, `pickups`, and the NBA around it: `games`, `news`.
//! Each is one read of the server (the host's `terminal` call), which works everything out; here it is
//! worded and laid out for the width there is. They act on the team the prompt is in, and on its day
//! folder unless the line names a day. `games` and `news` answer outside a team too.

use ratatui::style::Style;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::cmds::{name_player, num, pts, read_team, signed};
use super::data::{
    Adds, AddsLimitKind, Category, CellState, DayKind, DaySide, DayTag, FreeAgentsRead, Leader,
    Man, MatchDay, MatchRow, MatchupRead, NewsItem, NewsPlayer, NewsRead, NightGame,
    NightGamePlayer, NightGameState, NightRead, PickupRow, PickupsRead, RosterCell, RosterRead,
    RosterRow, SeatGroup, SideScore, TeamWeek, TodayMove, TodayRead, WeekTag, Who,
};
use super::paths::{day_name, fold, week_path, Choice, Place, ShellTeam, CLAIM};
use super::print::{
    acc, bold, dim, down, err, live, mid, note, plain, tone, up, warn, Block, Doc, Seg, Table,
};
use super::{watch, Cx};

/// `matchup`'s flags, for Tab.
pub(crate) const MATCHUP_FLAGS: [Choice; 1] =
    [("--watch", "keep it up to date while today's games are on")];
/// `fa`'s flags, for Tab.
pub(crate) const FA_FLAGS: [Choice; 4] = [
    ("--pos", "only a position: C, G, PG/SF"),
    ("--n", "how many (15)"),
    ("--waivers", "only those on waivers"),
    ("--free", "only those free to add now"),
];

/// The room a table's last column of remarks can be cut to before a narrower layout reads better.
pub(super) const REMARK: usize = 16;
/// A score read longer ago than this (seconds) says so.
pub(super) const OLD: i64 = 90;

// ---------------------------------------------------------------------------
// Asking
// ---------------------------------------------------------------------------

/// The server's answer to one command, or None with why printed.
pub(super) async fn read<T: DeserializeOwned>(
    cx: &Cx,
    what: &'static str,
    team: Option<&ShellTeam>,
    query: Value,
    reading: &str,
) -> Option<T> {
    cx.wait(format!("reading {reading}…"));
    let args = json!({ "teamId": team.map(|t| t.id), "what": what, "query": query });
    let answer = cx.get::<T>("terminal", args).await;
    cx.live(vec![]);
    match answer {
        Ok(a) => Some(a),
        Err(f) => {
            // The moves made are asked for as `git log`.
            let cmd = if what == "log" { "git" } else { what };
            cx.print(vec![err(cmd, f.message)]);
            None
        }
    }
}

/// The team the prompt is in, or None with what to do printed.
pub(super) fn my_team(cx: &Cx, cmd: &str) -> Option<ShellTeam> {
    let team = cx.cwd_team();
    if team.is_none() {
        cx.print(vec![err(
            cmd,
            "that needs a team: cd into one of yours (ls ~ lists them)",
        )]);
    }
    team
}

/// Too many words, or one that means nothing here: said with what the command takes.
fn unknown(cx: &Cx, cmd: &str, word: &str) {
    cx.print(vec![err(
        cmd,
        format!("don't know \"{word}\": help {cmd} says what it takes"),
    )]);
}

/// The day of the team's week a line is about: the one it names (`thu`, `tomorrow`), else the day
/// folder the prompt is in, else None (the server's own pick). Err once why not is printed.
pub(super) async fn day_of(
    cx: &Cx,
    cmd: &str,
    team: &ShellTeam,
    word: Option<&str>,
) -> Result<Option<DayTag>, ()> {
    let cwd = cx.cwd();
    if word.is_none() && day_name(&cwd).is_none() {
        return Ok(None);
    }
    let Some(week) = read_team(cx, team, cmd).await else {
        return Err(());
    };
    let index = match word {
        None => cx.day_at(&week, &cwd),
        Some(w) => match near(&week, w) {
            Some(near) => near.map(Some),
            None => cx.day_at(&week, &week_path(&team.slug, Some(w))),
        },
    };
    match index {
        Ok(i) => Ok(i.and_then(|i| tag(&week, i))),
        Err(e) => {
            cx.print(vec![err(cmd, e)]);
            Err(())
        }
    }
}

/// `today`, `tonight`, `tomorrow` and `yesterday` as a day of the week; None for any other word.
fn near(week: &TeamWeek, word: &str) -> Option<Result<usize, String>> {
    let step = match fold(word).as_str() {
        "today" | "tonight" => 0,
        "tomorrow" => 1,
        "yesterday" => -1,
        _ => return None,
    };
    let at = week.days.iter().position(|d| d.today);
    let day = at
        .and_then(|i| i.checked_add_signed(step))
        .and_then(|i| week.days.get(i));
    Some(match day {
        Some(d) => Ok(d.index),
        None => Err(format!("{word} isn't in this week")),
    })
}

fn tag(week: &TeamWeek, index: usize) -> Option<DayTag> {
    let d = week.days.iter().find(|d| d.index == index)?;
    Some(DayTag {
        index,
        key: d.key.clone(),
        label: d.label.clone(),
        kind: d.kind,
    })
}

/// The line that takes the prompt where a write is for `day` (None: today), when it isn't there:
/// "cd ..", "cd thu", "cd ../thu". A write works on the day folder it is typed in, today outside one.
/// `today` is the server's own ("Tue 11/10"), when the week the shell holds may be yesterday's.
fn step_to(cx: &Cx, day: Option<&DayTag>, today: Option<&str>) -> Option<String> {
    let at = match cx.place(&cx.cwd()) {
        Ok(Place::Day { day: at, key, .. }) => Some((at, key)),
        _ => None,
    };
    match (day, at) {
        (None, None) => None,
        (None, Some((Some(d), _))) if today.map_or(d.today, |t| t == d.label) => None,
        (None, Some((None, key))) if fold(&key) == "today" => None,
        (None, Some(_)) => Some("cd ..".into()),
        (Some(to), None) => Some(format!("cd {}", to.key)),
        (Some(to), Some((Some(d), _))) if d.index == to.index => None,
        (Some(to), Some(_)) => Some(format!("cd ../{}", to.key)),
    }
}

/// The widest of a table's layouts that fits the screen (they come widest first), else the last.
/// What a pipe works on is the widest (`grep C` reads the positions a narrow one leaves out), and
/// what it leaves is fitted then.
pub(super) fn fitting(cx: &Cx, layouts: Vec<Table>) -> Block {
    let mut layouts = layouts.into_iter().map(|t| t.tail(REMARK));
    let mut t = layouts.next().unwrap_or_default();
    t.narrower = layouts.collect();
    Block::Table(match cx.piped() {
        true => t,
        false => t.fitted(cx.st(|s| s.cols)),
    })
}

/// Prose two cells in.
pub(super) fn para(segs: Vec<Seg>) -> Block {
    Block::Para { segs, indent: 2 }
}

/// Remarks on one line: "out Left Knee · protected".
pub(super) fn remarks(parts: Vec<Vec<Seg>>) -> Vec<Seg> {
    let mut out = vec![];
    for part in parts.into_iter().filter(|p| !p.is_empty()) {
        if !out.is_empty() {
            out.push(dim(" · "));
        }
        out.extend(part);
    }
    out
}

// ---------------------------------------------------------------------------
// today
// ---------------------------------------------------------------------------

pub(crate) async fn today(cx: &Cx, args: &[String]) {
    let Some(team) = my_team(cx, "today") else {
        return;
    };
    if let Some(w) = args.first() {
        return unknown(cx, "today", w);
    }
    let reading = format!("{}'s moves for today", team.name);
    if let Some(t) = read::<TodayRead>(cx, "today", Some(&team), json!({}), &reading).await {
        cx.print(today_doc(cx, &team.name, &t));
    }
}

fn today_doc(cx: &Cx, team: &str, t: &TodayRead) -> Doc {
    let day = t.day.as_ref().map(|d| format!(" · {d}"));
    let mut doc = vec![para(vec![
        bold(team),
        dim(format!("   today{}", day.unwrap_or_default())),
    ])];
    if t.moves.is_empty() {
        doc.push(note("nothing to do: your best lineup is in"));
    }
    let step = step_to(cx, None, t.day.as_deref());
    if let Some(step) = step.filter(|_| t.moves.iter().any(|m| m.write.is_some())) {
        doc.push(para(vec![
            dim("a command works on the day you're in, so for today "),
            acc(step),
            dim(" first"),
        ]));
    }
    for m in &t.moves {
        let mut line = vec![plain(m.title.clone())];
        if let Some(d) = &m.detail {
            line.push(dim(format!("  {d}")));
        }
        doc.push(para(line));
        if let Some(c) = command(m) {
            doc.push(Block::Para {
                segs: vec![dim("❯ "), acc(c)],
                indent: 4,
            });
        }
    }
    if !t.idle.is_empty() {
        let who = t.idle.join(", ");
        doc.push(note(format!("a game today and no spot to play it: {who}")));
    }
    if let Some(why) = &t.adds_blocked {
        doc.push(note(format!("no pickup to offer: {}", lower(why))));
    } else if t.no_pool {
        doc.push(para(vec![warn(
            "the free agents couldn't be read, so no pickup was looked for",
        )]));
    }
    doc
}

/// The line that makes a move, as it would be typed: "swap derrick white josh hart".
fn command(m: &TodayMove) -> Option<String> {
    let write = m.write.as_ref()?;
    let who = m.player.name.to_lowercase();
    Some(match (write.as_str(), &m.other) {
        ("auto", _) => write.clone(),
        ("add", Some(o)) => format!("add {who} drop {}", o.name.to_lowercase()),
        (_, Some(o)) => format!("{write} {who} {}", o.name.to_lowercase()),
        (_, None) => format!("{write} {who}"),
    })
}

/// "Every add is used" as the middle of a line.
fn lower(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// matchup
// ---------------------------------------------------------------------------

pub(crate) async fn matchup(cx: &Cx, args: &[String]) {
    let Some(team) = my_team(cx, "matchup") else {
        return;
    };
    let is_watch = |w: &&String| matches!(w.as_str(), "--watch" | "-w");
    let words: Vec<&String> = args.iter().filter(|w| !is_watch(w)).collect();
    if let Some(w) = words.iter().find(|w| w.starts_with('-')).or(words.get(1)) {
        return unknown(cx, "matchup", w);
    }
    let word = words.first().map(|w| w.as_str());
    let Ok(day) = day_of(cx, "matchup", &team, word).await else {
        return;
    };
    // A pipe gets the matchup as it stands, and its end.
    let watch = args.iter().any(|w| is_watch(&w)) && !cx.batch();
    if watch && day.as_ref().is_some_and(|d| d.kind != DayKind::Today) {
        let why = "--watch follows today's games: matchup today --watch";
        return cx.print(vec![err("matchup", why)]);
    }
    let query = json!({ "day": day.map(|d| d.index) });
    let reading = format!("{}'s matchup", team.name);
    match read::<MatchupRead>(cx, "matchup", Some(&team), query, &reading).await {
        Some(m) if watch => watch::follow(cx, &team, m).await,
        Some(m) => cx.print(matchup_doc(cx, &m)),
        None => {}
    }
}

pub(super) fn matchup_doc(cx: &Cx, m: &MatchupRead) -> Doc {
    let mut doc = vec![para(score_line(m)), para(finish_line(m))];
    if !m.categories.is_empty() {
        doc.push(Block::Table(categories(m)));
    }
    if let Some(day) = &m.day {
        doc.push(Block::Line(vec![]));
        doc.push(para(day_line(cx, day)));
        doc.push(fitting(
            cx,
            vec![day_table(cx, day, true), day_table(cx, day, false)],
        ));
        if let Some(about) = borrowed(day) {
            doc.push(note(about));
        }
    }
    doc
}

/// "Paint Beasts 412.5 v Lvl. 9 Ogres 398.0   week 10 · Dec 21 – 27"
pub(super) fn score_line(m: &MatchupRead) -> Vec<Seg> {
    let side = |s: &SideScore, count: Option<usize>| {
        let score = match (count, s.now) {
            (Some(n), _) => format!(" {n}"),
            (None, now) => format!(" {}", pts(now)),
        };
        [bold(s.name.clone()), plain(score)]
    };
    let mut line = vec![];
    line.extend(side(&m.you, m.record.as_ref().map(|r| r.won)));
    line.push(dim(" v "));
    line.extend(side(&m.opp, m.record.as_ref().map(|r| r.lost)));
    if let Some(r) = m.record.as_ref().filter(|r| r.tied > 0) {
        line.push(dim(format!(" · {} tied", r.tied)));
    }
    line.push(dim(format!("   {}", week_words(&m.week))));
    line
}

pub(super) fn week_words(w: &WeekTag) -> String {
    let week = (w.period > 0).then(|| format!("week {}", w.period));
    [week, w.range.clone()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The projected finish, the chance to win, and the starts left; how old the score is, once it is.
pub(super) fn finish_line(m: &MatchupRead) -> Vec<Seg> {
    let mut parts: Vec<Vec<Seg>> = vec![];
    if m.you.projected.is_some() || m.opp.projected.is_some() {
        parts.push(vec![
            dim("projected "),
            plain(pts(m.you.projected)),
            dim(" v "),
            plain(pts(m.opp.projected)),
        ]);
    }
    if let Some(c) = m.chance {
        let percent = format!("{}%", (c * 100.0).round());
        let said = if c >= 0.5 { up(percent) } else { down(percent) };
        parts.push(vec![said, dim(" to win")]);
    }
    parts.push(vec![
        dim("games left "),
        plain(m.you.left.to_string()),
        dim(" v "),
        plain(m.opp.left.to_string()),
    ]);
    if m.age > OLD {
        parts.push(vec![warn(format!("read {} ago", ago(m.age)))]);
    }
    remarks(parts)
}

pub(super) fn ago(seconds: i64) -> String {
    let minutes = (seconds as f64 / 60.0).round() as i64;
    if minutes < 90 {
        format!("{minutes} min")
    } else {
        format!("{} h", (minutes as f64 / 60.0).round())
    }
}

/// A category league's stats, the one who leads each in green (you) or red (them).
pub(super) fn categories(m: &MatchupRead) -> Table {
    let ahead = m.categories.iter().any(|c| c.projected);
    let mut t = Table::headed(&["CAT", ">YOU", ">THEM", ""]);
    for c in &m.categories {
        let (you, opp) = (stat(c, c.you), stat(c, c.opp));
        let (you, opp, word) = match c.leader {
            Some(Leader::You) => (up(you), plain(opp), dim("you")),
            Some(Leader::Opp) => (plain(you), down(opp), dim("them")),
            _ => (plain(you), plain(opp), dim("tied")),
        };
        let mut tail = vec![word];
        if c.projected {
            tail.push(dim(" · projected"));
        }
        if c.lower_is_better {
            tail.push(dim(" · fewer wins"));
        }
        t = t.row(vec![
            vec![if c.projected || !ahead {
                plain(c.label.clone())
            } else {
                mid(c.label.clone())
            }],
            vec![you],
            vec![opp],
            tail,
        ]);
    }
    t
}

/// ".481" for a rate, "212" for a count, "1,034.5" for points.
pub(super) fn stat(c: &Category, n: f64) -> String {
    if c.is_rate {
        let s = num(Some(n), 3);
        return s.strip_prefix('0').map(str::to_string).unwrap_or(s);
    }
    if n.fract() == 0.0 {
        format!("{n}")
    } else {
        pts(Some(n))
    }
}

/// "Tue 12/22 · today   you 140.0 of 202.4 · 3 on now   them …": on a narrow screen, a row a side.
pub(super) fn day_line(cx: &Cx, d: &MatchDay) -> Vec<Seg> {
    let when = match d.kind {
        DayKind::Today => " · today",
        DayKind::Past => " · final",
        DayKind::Future | DayKind::Unknown => " · projected",
    };
    let line = |between: &str| {
        let mut line = vec![bold(d.label.clone()), dim(when)];
        for (who, side) in [("you", &d.you), ("them", &d.opp)] {
            line.push(plain(between));
            line.push(dim(format!("{who} ")));
            line.extend(side_points(side, d.kind));
        }
        line
    };
    let one = line("   ");
    let width: usize = one.iter().map(Seg::width).sum();
    if width + 2 <= usize::from(cx.st(|s| s.cols)) {
        one
    } else {
        line("\n")
    }
}

fn side_points(s: &DaySide, kind: DayKind) -> Vec<Seg> {
    match kind {
        DayKind::Past => vec![plain(pts(s.actual.or(s.projected)))],
        DayKind::Future | DayKind::Unknown => {
            vec![plain(pts(s.projected)), dim(count(s.to_play, "game"))]
        }
        DayKind::Today => {
            let mut out = vec![
                plain(pts(Some(s.actual.unwrap_or(0.0)))),
                dim(format!(" of {}", pts(s.projected))),
            ];
            if s.live > 0 {
                out.push(live(format!(" · {} on now", s.live)));
            }
            if s.to_play > 0 {
                out.push(dim(format!(" · {} to play", s.to_play)));
            }
            out
        }
    }
}

/// " · 4 games"
fn count(n: usize, word: &str) -> String {
    format!(" · {n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Both sides around the spot: name, game and points on the left, the same mirrored on the right.
/// Without the games (a narrow screen), the points' look still says how each stands: bold scored,
/// live in the live color, gray to come.
pub(super) fn day_table(cx: &Cx, d: &MatchDay, wide: bool) -> Table {
    let mut t = if wide {
        Table::headed(&["YOU", "", ">", "", ">", "", "THEM"])
    } else {
        Table::headed(&["YOU", ">", "", ">", "THEM"])
    };
    for r in &d.rows {
        let mut row = vec![
            man_name(cx, r.you.as_ref()),
            man_game(r.you.as_ref()),
            vec![man_points(r.you.as_ref())],
            spot(r),
            vec![man_points(r.opp.as_ref())],
            man_game(r.opp.as_ref()),
            man_name(cx, r.opp.as_ref()),
        ];
        if !wide {
            row.remove(5);
            row.remove(1);
        }
        t = t.row(row);
    }
    t
}

/// The spot, with an arrow to who leads it.
fn spot(r: &MatchRow) -> Vec<Seg> {
    let slot = format!("{:<2}", r.slot);
    let slot = if r.group == SeatGroup::Active {
        plain(slot)
    } else {
        dim(slot)
    };
    let (left, right) = match r.edge {
        Some(Leader::You) => (up("◂ "), plain("  ")),
        Some(Leader::Opp) => (plain("  "), down(" ▸")),
        _ => (plain("  "), plain("  ")),
    };
    vec![left, slot, right]
}

fn man_name(cx: &Cx, m: Option<&Man>) -> Vec<Seg> {
    let Some(m) = m else {
        return vec![dim("(open)")];
    };
    let look = if m.counts || m.game.is_some() {
        Style::default()
    } else {
        tone::dim()
    };
    let mut cell = vec![cx.name(&m.player, look)];
    // Out is on his game already ("@LAL OUT"); a doubt isn't.
    let out = m.game.as_ref().is_some_and(|g| g.state == "out");
    if let Some(h) = m.health.as_deref().filter(|_| !out) {
        cell.push(warn(format!(" {}", brief(h))));
    }
    cell
}

fn man_game(m: Option<&Man>) -> Vec<Seg> {
    let Some(g) = m.and_then(|m| m.game.as_ref()) else {
        return vec![];
    };
    vec![match g.state.as_str() {
        "none" => dim(""),
        "live" => live(g.text.clone()),
        "out" => warn(g.text.clone()),
        "dnp" | "final" => dim(g.text.clone()),
        _ => mid(g.text.clone()),
    }]
}

fn man_points(m: Option<&Man>) -> Seg {
    let Some(m) = m else { return plain("") };
    let on = m.game.as_ref().is_some_and(|g| g.state == "live");
    match m.points {
        None => dim("·"),
        Some(p) if m.projected || !m.counts => dim(num(Some(p), 1)),
        Some(p) if on => live(num(Some(p), 1)),
        Some(p) => bold(num(Some(p), 1)),
    }
}

/// The server's word for his health, as a table has room for it.
pub(super) fn brief(health: &str) -> &str {
    match health {
        "day to day" => "dtd",
        "questionable" => "ques",
        "doubtful" => "doub",
        "suspension" | "suspended" => "susp",
        other => other,
    }
}

/// Whose spots are today's, not the day's own.
pub(super) fn borrowed(d: &MatchDay) -> Option<String> {
    let whose = match (d.as_today.you, d.as_today.opp) {
        (false, false) => return None,
        (true, false) => "your lineup is",
        (false, true) => "their lineup is",
        (true, true) => "both lineups are",
    };
    Some(match d.kind {
        DayKind::Past => format!("{whose} today's: that day's wasn't recorded"),
        _ => format!("{whose} today's: a later day's isn't set yet"),
    })
}

// ---------------------------------------------------------------------------
// roster
// ---------------------------------------------------------------------------

pub(crate) async fn roster(cx: &Cx, args: &[String]) {
    let Some(team) = my_team(cx, "roster") else {
        return;
    };
    let words: Vec<String> = args.iter().map(|a| fold(a)).collect();
    let them = match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] | ["you"] | ["mine"] => false,
        ["them"] | ["opp"] | ["opponent"] | ["theirs"] => true,
        [_, _, ..] => return unknown(cx, "roster", &args[1]),
        _ => return unknown(cx, "roster", &args[0]),
    };
    let query = json!({ "them": them });
    let reading = if them {
        "the opponent's roster".to_string()
    } else {
        format!("{}'s roster", team.name)
    };
    if let Some(r) = read::<RosterRead>(cx, "roster", Some(&team), query, &reading).await {
        cx.print(roster_doc(cx, &r));
    }
}

fn roster_doc(cx: &Cx, r: &RosterRead) -> Doc {
    let cols = cx.st(|s| s.cols);
    let by_day = roster_table(cx, r, RosterLook::Days).tail(REMARK);
    let wide = by_day.fits(cols);
    let table = if wide {
        Block::Table(by_day)
    } else {
        let looks = [RosterLook::Letters, RosterLook::Short];
        fitting(cx, looks.map(|l| roster_table(cx, r, l)).into())
    };
    let key = if wide {
        "points on days played, who he plays on days to come (gray: on the bench) · FPTS a game this week"
    } else {
        "PLAYS: the days he has a game (gray: played) · LEFT: games to come · FPTS a game this week"
    };
    vec![
        para(vec![
            bold(r.team.clone()),
            dim(format!("   {}", week_words(&r.week))),
        ]),
        table,
        para(vec![dim(key)]),
    ]
}

/// A roster's layouts, widest first: a column a day, the days as letters, and those with no positions.
#[derive(Clone, Copy, PartialEq)]
enum RosterLook {
    Days,
    Letters,
    Short,
}

fn roster_table(cx: &Cx, r: &RosterRead, look: RosterLook) -> Table {
    let wide = look == RosterLook::Days;
    // The opponent's players come without theirs.
    let positions = look != RosterLook::Short && r.rows.iter().any(|x| pos_of(x).is_some());
    let mut cols: Vec<String> = vec!["SLOT".into(), "PLAYER".into()];
    if positions {
        cols.push("POS".into());
    }
    if wide {
        cols.extend(r.days.iter().map(|d| {
            let day = d.key.split('-').next().unwrap_or(&d.key).to_uppercase();
            let today = if d.kind == DayKind::Today { "◂" } else { "" };
            format!(">{day}{today}")
        }));
    } else {
        cols.push("PLAYS".into());
    }
    cols.extend([">LEFT".into(), ">FPTS".into(), "".into()]);
    let names: Vec<&str> = cols.iter().map(String::as_str).collect();
    let mut t = Table::headed(&names);
    for x in &r.rows {
        t = t.row(roster_row(cx, r, x, positions, wide));
    }
    t
}

fn pos_of(r: &RosterRow) -> Option<String> {
    r.player.as_ref()?.pos.clone().filter(|p| !p.is_empty())
}

fn roster_row(
    cx: &Cx,
    r: &RosterRead,
    x: &RosterRow,
    positions: bool,
    wide: bool,
) -> Vec<Vec<Seg>> {
    let slot = if x.group == SeatGroup::Active {
        plain(x.slot.clone())
    } else {
        dim(x.slot.clone())
    };
    let Some(p) = &x.player else {
        return vec![vec![slot], vec![dim("(open)")]];
    };
    let mut row = vec![vec![slot], vec![cx.name(&Who::from(p), Style::default())]];
    if positions {
        row.push(vec![dim(pos_of(x).unwrap_or_default())]);
    }
    if wide {
        row.extend(r.days.iter().enumerate().map(|(i, _)| {
            let cell = x.days.get(i).and_then(Option::as_ref);
            vec![day_cell(cell)]
        }));
    } else {
        row.push(plays(&r.days, |i| {
            x.days.get(i).and_then(Option::as_ref).map(played)
        }));
    }
    row.push(vec![plain(x.left.to_string())]);
    row.push(vec![plain(num(x.worth, 1))]);
    let health = x.health.as_ref().map(|h| {
        let why = x.reason.as_ref().map(|w| dim(format!(" {w}")));
        [Some(warn(h.clone())), why].into_iter().flatten().collect()
    });
    let notes = x.notes.iter().map(|n| vec![dim(n.clone())]);
    row.push(remarks(health.into_iter().chain(notes).collect()));
    row
}

/// A day of his, on a wide roster: points once played, the opponent before.
fn day_cell(c: Option<&RosterCell>) -> Seg {
    let Some(c) = c else { return dim("·") };
    let points = || num(c.points, 1);
    let opp = || c.opp.clone().unwrap_or_else(|| "yes".into());
    match c.state {
        CellState::Live => live(points()),
        CellState::Final if c.counts => plain(points()),
        CellState::Final => dim(points()),
        CellState::Out => warn("out"),
        CellState::Dnp => dim("dnp"),
        _ if c.counts => mid(opp()),
        _ => dim(opp()),
    }
}

/// How a day he has a game on is lettered: live, still to come, ruled out, or over.
fn played(c: &RosterCell) -> Style {
    match c.state {
        CellState::Live => tone::live(),
        CellState::Out => tone::warn(),
        CellState::Final | CellState::Dnp => tone::dim(),
        _ => tone::plain(),
    }
}

/// The week as a letter a day, a dot where he has no game: "M·W·F··".
fn plays(days: &[DayTag], look: impl Fn(usize) -> Option<Style>) -> Vec<Seg> {
    days.iter()
        .enumerate()
        .map(|(i, d)| match look(i) {
            Some(style) => {
                let letter = d.key.chars().next().unwrap_or('?').to_uppercase();
                Seg::new(letter.to_string(), style)
            }
            None => dim("·"),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// fa
// ---------------------------------------------------------------------------

/// What `fa` was asked.
#[derive(Debug, Default, PartialEq)]
struct FaAsk {
    day: Option<String>,
    pos: Option<String>,
    n: Option<u64>,
    status: Option<&'static str>,
}

/// `fa thu --pos C --n 5 --waivers`, in any order; a bare position (`fa thu c`) or count is taken as one.
fn fa_ask(args: &[String]) -> Result<FaAsk, String> {
    let mut ask = FaAsk::default();
    let mut words = args.iter();
    let count = |s: &str| match s.parse::<u64>() {
        Ok(n) if n > 0 => Ok(Some(n)),
        _ => Err(format!("--n takes how many to list, not \"{s}\"")),
    };
    while let Some(w) = words.next() {
        let (flag, given) = match w.split_once('=') {
            Some((f, v)) if f.starts_with('-') => (f.to_string(), Some(v.to_string())),
            _ => (w.clone(), None),
        };
        let mut value = |what: &str| {
            let v = given.clone().or_else(|| words.next().cloned());
            v.filter(|v| !v.is_empty() && !v.starts_with('-'))
                .ok_or_else(|| format!("{flag} needs {what}"))
        };
        match flag.as_str() {
            "--pos" | "-p" => ask.pos = Some(value("a position: --pos C")?),
            "--n" | "-n" => ask.n = count(&value("a number: --n 10")?)?,
            "--waivers" if ask.status != Some("free") => ask.status = Some("waivers"),
            "--free" if ask.status != Some("waivers") => ask.status = Some("free"),
            "--waivers" | "--free" => return Err("--waivers or --free, not both".into()),
            f if f.starts_with('-') => return Err(format!("no flag {f}: help fa lists them")),
            _ if is_position(w) && ask.pos.is_none() => ask.pos = Some(w.clone()),
            _ if w.parse::<u64>().is_ok() && ask.n.is_none() => ask.n = count(w)?,
            _ if ask.day.is_none() => ask.day = Some(w.clone()),
            _ => return Err(format!("don't know \"{w}\": help fa says what it takes")),
        }
    }
    Ok(ask)
}

/// "C", "pg/sf"
fn is_position(w: &str) -> bool {
    const KNOWN: [&str; 7] = ["pg", "sg", "sf", "pf", "c", "g", "f"];
    w.split(['/', ','])
        .all(|p| KNOWN.contains(&p.to_lowercase().as_str()))
}

pub(crate) async fn free_agents(cx: &Cx, args: &[String]) {
    let Some(team) = my_team(cx, "fa") else {
        return;
    };
    let ask = match fa_ask(args) {
        Ok(a) => a,
        Err(e) => return cx.print(vec![err("fa", e)]),
    };
    let Ok(day) = day_of(cx, "fa", &team, ask.day.as_deref()).await else {
        return;
    };
    let query = json!({
        "day": day.map(|d| d.index), "pos": ask.pos, "n": ask.n.map(|n| n.min(50)), "status": ask.status,
    });
    let reading = "the free agents";
    if let Some(f) = read::<FreeAgentsRead>(cx, "fa", Some(&team), query, reading).await {
        let week = cx.read_week();
        let days = week.as_deref().map(day_tags).unwrap_or_default();
        cx.print(fa_doc(cx, &f, &days, &ask));
    }
}

fn day_tags(w: &TeamWeek) -> Vec<DayTag> {
    w.days.iter().filter_map(|d| tag(w, d.index)).collect()
}

fn fa_doc(cx: &Cx, f: &FreeAgentsRead, days: &[DayTag], ask: &FaAsk) -> Doc {
    let kind = match ask.status {
        Some("waivers") => "players on waivers",
        Some(_) => "free agents you can add now",
        None => "free agents",
    };
    let at = ask
        .pos
        .as_ref()
        .map(|p| format!(" at {}", p.to_uppercase()))
        .unwrap_or_default();
    let whom = match &f.day {
        Some(d) => format!("{kind}{at} with a game {}", d.label),
        None => format!("{kind}{at}"),
    };
    if f.rows.is_empty() {
        return vec![note(format!("no {whom}"))];
    }
    let by = match &f.day {
        Some(d) => format!("by what each adds {}", weekday(d)),
        None => "by what each adds to your week".to_string(),
    };
    let looks = [FaLook::Full, FaLook::NoTeam, FaLook::Short];
    let tables = looks.map(|l| fa_table(cx, f, days, l));
    let mut doc = vec![
        para(vec![dim(format!("{whom}, {by}{}", gives_up(f)))]),
        fitting(cx, tables.into()),
    ];
    let mut tail = vec![];
    if f.found > f.rows.len() {
        tail.push(format!("{} of {}", f.rows.len(), f.found));
    }
    tail.extend(f.adds.as_ref().and_then(adds_words));
    tail.extend(how_to_add(cx, f));
    doc.push(para(vec![dim(tail.join(" · "))]));
    doc
}

/// The free agents' layouts, widest first: every column, no position or team, and only the gains.
#[derive(Clone, Copy, PartialEq)]
enum FaLook {
    Full,
    NoTeam,
    Short,
}

fn fa_table(cx: &Cx, f: &FreeAgentsRead, days: &[DayTag], look: FaLook) -> Table {
    let (team, short) = (look == FaLook::Full, look == FaLook::Short);
    let plays_col = !days.is_empty() && !short;
    let mut cols: Vec<String> = vec![">#".into(), "PLAYER".into()];
    if team {
        cols.extend(["POS".into(), "TEAM".into()]);
    }
    if let Some(d) = &f.day {
        cols.extend(["GAME".into(), format!(">+{}", weekday(d).to_uppercase())]);
    }
    cols.push(">+WEEK".into());
    if plays_col {
        cols.push("PLAYS".into());
    }
    cols.extend([">FPTS".into(), "".into()]);
    let names: Vec<&str> = cols.iter().map(String::as_str).collect();
    let mut t = Table::headed(&names);
    for (i, r) in f.rows.iter().enumerate() {
        let mut row = vec![
            vec![dim((i + 1).to_string())],
            vec![cx.name(&Who::from(&r.player), Style::default())],
        ];
        if team {
            row.push(vec![dim(r.player.pos.clone().unwrap_or_default())]);
            row.push(vec![dim(r.player.team.clone().unwrap_or_default())]);
        }
        if f.day.is_some() {
            row.push(vec![mid(r.opp.clone().unwrap_or_default())]);
            row.push(vec![gain(r.day.unwrap_or(0.0))]);
        }
        row.push(vec![gain(r.week)]);
        if plays_col {
            row.push(plays(days, |i| r.plays.contains(&i).then(tone::plain)));
        }
        row.push(vec![plain(num(Some(r.worth), 1))]);
        let health = r.health.iter().map(|h| vec![warn(h.clone())]);
        let waivers = r.waivers.then(|| vec![warn("waivers")]);
        let drop = r.drop.iter().map(|d| vec![dim(format!("for {}", d.name))]);
        row.push(remarks(health.chain(waivers).chain(drop).collect()));
        t = t.row(row);
    }
    t
}

/// "thu"
fn weekday(d: &DayTag) -> String {
    d.label.split(' ').next().unwrap_or(&d.key).to_string()
}

fn gain(n: f64) -> Seg {
    if n >= 0.05 {
        up(signed(n))
    } else if n <= -0.05 {
        down(signed(n))
    } else {
        dim("0.0")
    }
}

/// Who goes for him: ", dropping Walker Kessler", or an open spot.
fn gives_up(f: &FreeAgentsRead) -> String {
    match &f.drop {
        Some(d) => format!(", dropping {}", d.name),
        None if f.room > 0 => ", into your open roster spot".into(),
        None => String::new(),
    }
}

/// "5 of 7 adds left, 1 scheduled"
fn adds_words(a: &Adds) -> Option<String> {
    let mut said = match (a.kind, a.left, a.total) {
        (AddsLimitKind::Total, Some(left), Some(total)) => {
            format!("{left} of {total} adds left this week")
        }
        (AddsLimitKind::None, ..) => "no limit on adds".to_string(),
        _ => format!("{} adds left this season", a.season_left?),
    };
    if let Some(n) = a.scheduled.filter(|n| *n > 0) {
        said.push_str(&format!(", {n} scheduled"));
    }
    Some(said)
}

/// How the first of them is picked up, as it would be typed, with who goes for him: "add derrick
/// white drop walker kessler picks him up". On waivers he is claimed.
fn how_to_add(cx: &Cx, f: &FreeAgentsRead) -> Option<String> {
    let first = f.rows.first()?;
    let day = f.day.as_ref().filter(|_| f.scheduled);
    // ESPN takes no add of him now, only a claim: a pickup for the day his waivers end, from any folder.
    let claimed = first.waivers && day.is_none();
    let step = step_to(cx, day, None).filter(|_| !claimed);
    let step = step.map(|s| format!("{s}, then "));
    let drop = first.drop.as_ref().or(f.drop.as_ref());
    let drop = drop.map(|d| format!(" drop {}", d.name.to_lowercase()));
    let add = format!(
        "{}add {}{}",
        step.unwrap_or_default(),
        first.player.name.to_lowercase(),
        drop.unwrap_or_default()
    );
    Some(match (day, &f.adds_from) {
        (Some(_), _) => format!("{add} schedules it"),
        _ if claimed => format!("{add} {CLAIM} claims him"),
        (_, Some(from)) => format!("{add} now counts from {}", weekday(from)),
        _ => format!("{add} picks him up"),
    })
}

// ---------------------------------------------------------------------------
// pickups
// ---------------------------------------------------------------------------

pub(crate) async fn pickups(cx: &Cx, args: &[String]) {
    let Some(team) = my_team(cx, "pickups") else {
        return;
    };
    if let Some(w) = args.first() {
        return unknown(cx, "pickups", w);
    }
    let reading = "the scheduled pickups";
    if let Some(p) = read::<PickupsRead>(cx, "pickups", Some(&team), json!({}), reading).await {
        cx.print(pickups_doc(cx, &p));
    }
}

fn pickups_doc(cx: &Cx, p: &PickupsRead) -> Doc {
    let mut doc = vec![];
    if p.waiting.is_empty() {
        doc.push(note(
            "none scheduled: add a free agent from a later day's folder and it waits for that day",
        ));
    } else {
        doc.extend(pickup_table(cx, "SCHEDULED", "TRIED", &p.waiting));
        if let Some(one) = p.waiting.iter().find(|r| !r.lane) {
            let last = one.add.name.split(' ').next_back().unwrap_or_default();
            doc.push(note(format!(
                "cancel {} calls one off",
                last.to_lowercase()
            )));
        }
    }
    if !p.done.is_empty() {
        doc.push(Block::Line(vec![]));
        doc.extend(pickup_table(cx, "LATELY", "MADE", &p.done));
    }
    if let Some(adds) = p.adds.as_ref().and_then(adds_words) {
        doc.push(note(adds));
    }
    doc
}

fn pickup_table(cx: &Cx, title: &str, when: &str, rows: &[PickupRow]) -> Vec<Block> {
    let mut t = Table::headed(&[title, "ADD", "DROP", when, ""]);
    for r in rows {
        let mut add = vec![cx.name(&r.add, Style::default())];
        add.extend(r.team.as_ref().map(|t| dim(format!(" {t}"))));
        t = t.row(vec![
            vec![plain(r.day.clone())],
            add,
            vec![pickup_drop(cx, r)],
            vec![pickup_at(r)],
            pickup_remarks(r),
        ]);
    }
    let t = t.tail(REMARK);
    if t.fits(cx.st(|s| s.cols)) {
        return vec![Block::Table(t)];
    }
    // No room for the columns: a line each, with how it stands under it.
    let mut out = vec![note(title.to_lowercase())];
    for r in rows {
        out.push(para(vec![
            acc(r.day.clone()),
            plain("  "),
            cx.name(&r.add, Style::default()),
            dim(" for "),
            pickup_drop(cx, r),
        ]));
        let at = match (&r.at, r.status.as_str()) {
            (_, "pending") => vec![dim("tried "), pickup_at(r)],
            (Some(_), _) => vec![pickup_at(r)],
            _ => vec![],
        };
        out.push(Block::Para {
            segs: remarks(vec![pickup_remarks(r), at]),
            indent: 4,
        });
    }
    out
}

fn pickup_drop(cx: &Cx, r: &PickupRow) -> Seg {
    match &r.drop {
        Some(d) => cx.name(d, tone::mid()),
        None => dim("nobody"),
    }
}

/// When it is tried (now, once it is due), or was made.
fn pickup_at(r: &PickupRow) -> Seg {
    match (&r.at, r.status.as_str()) {
        (Some(at), _) => mid(at.clone()),
        (None, "pending") => mid("now"),
        _ => dim("·"),
    }
}

fn pickup_remarks(r: &PickupRow) -> Vec<Seg> {
    let status = match r.status.as_str() {
        "pending" => vec![],
        "executed" => vec![up("made")],
        "failed" => vec![down("failed")],
        other => vec![dim(other.to_string())],
    };
    let note = r.note.iter().map(|n| dim(n.clone())).collect();
    let lane = r.lane.then(|| dim("stream lane")).into_iter().collect();
    remarks(vec![status, note, lane])
}

// ---------------------------------------------------------------------------
// games
// ---------------------------------------------------------------------------

pub(crate) async fn games(cx: &Cx, args: &[String]) {
    if let Some(w) = args.get(1) {
        return unknown(cx, "games", w);
    }
    let word = args.first().map(String::as_str);
    let team = cx.cwd_team();
    // A day of the team's week is that day; any other night is the server's to read ("12/25").
    let when = match &team {
        Some(t) => match night(cx, t, "games", word).await {
            Ok(when) => when,
            Err(()) => return,
        },
        None => word.map(str::to_string),
    };
    let query = json!({ "when": when });
    if let Some(n) = read::<NightRead>(cx, "games", team.as_ref(), query, "the games").await {
        cx.print(games_doc(cx, &n));
    }
}

/// The night asked for in a team: a day of its week by its date, else the word as typed.
pub(super) async fn night(
    cx: &Cx,
    team: &ShellTeam,
    cmd: &str,
    word: Option<&str>,
) -> Result<Option<String>, ()> {
    let cwd = cx.cwd();
    let path = match word {
        Some(w) if fold(w).starts_with(|c: char| c.is_ascii_alphabetic()) => {
            week_path(&team.slug, Some(w))
        }
        Some(w) => return Ok(Some(w.to_string())),
        None if day_name(&cwd).is_none() => return Ok(None),
        None => cwd,
    };
    let Some(week) = read_team(cx, team, cmd).await else {
        return Err(());
    };
    let index = match cx.day_at(&week, &path) {
        Ok(Some(i)) => i,
        // "tomorrow", or a day the week doesn't have: the server's own reading of it.
        _ => return Ok(word.map(str::to_string)),
    };
    let day = week.days.iter().find(|d| d.index == index);
    Ok(day.map(|d| d.date.clone()))
}

fn games_doc(cx: &Cx, n: &NightRead) -> Doc {
    if n.games.is_empty() {
        return vec![note(format!("no games {}", n.label))];
    }
    let who = n
        .games
        .iter()
        .any(|g| !g.you.is_empty() || !g.opp.is_empty());
    let mut full = Table::headed(&[">AWAY", ">", "HOME", ">", "WHEN", "YOURS", "THEIRS"]);
    let mut scores = Table::headed(&[">AWAY", ">", "HOME", ">", "WHEN"]);
    for g in &n.games {
        let row = game_row(g);
        scores = scores.row(row.clone());
        full = full.row([row, vec![men(cx, &g.you), men(cx, &g.opp)]].concat());
    }
    let today = n.day.as_ref().is_some_and(|d| d.kind == DayKind::Today);
    let many = if n.games.len() == 1 { "" } else { "s" };
    let mut head = vec![
        bold(n.label.clone()),
        dim(format!(" · {} game{many}", n.games.len())),
    ];
    if today {
        head.push(dim(" · today"));
    }
    let mut doc = vec![para(head)];
    if !who {
        doc.push(Block::Table(scores));
        return doc;
    }
    if full.fits(cx.st(|s| s.cols)) {
        doc.push(Block::Table(full));
    } else {
        // No room beside the scores: who plays goes under them.
        doc.push(Block::Table(scores));
        for (whose, side) in [("yours", 0), ("theirs", 1)] {
            let all: Vec<NightGamePlayer> = n
                .games
                .iter()
                .flat_map(|g| if side == 0 { &g.you } else { &g.opp })
                .cloned()
                .collect();
            if !all.is_empty() {
                let mut segs = vec![dim(format!("{whose} "))];
                segs.extend(men(cx, &all));
                doc.push(para(segs));
            }
        }
    }
    doc.push(note("gray: on the bench that day"));
    doc
}

/// Who plays, the score, and when: the winner in bold once it is over.
fn game_row(g: &NightGame) -> Vec<Vec<Seg>> {
    let over = g.state == NightGameState::Final;
    let side = |name: &str, own: Option<i64>, other: Option<i64>| {
        let name = if over && own > other {
            bold(name)
        } else {
            plain(name)
        };
        let score = own.map(|n| n.to_string()).unwrap_or_default();
        let score = if over && own < other {
            dim(score)
        } else {
            plain(score)
        };
        [vec![name], vec![score]]
    };
    let when = match g.state {
        NightGameState::Live => live(g.when.clone()),
        NightGameState::Final => dim(g.when.clone()),
        _ => mid(g.when.clone()),
    };
    let mut row = vec![];
    row.extend(side(&g.away, g.away_score, g.home_score));
    row.extend(side(&g.home, g.home_score, g.away_score));
    row.push(vec![when]);
    row
}

/// "Wembanyama 41.5, Castle": who plays in a game, with his points once he has some.
fn men(cx: &Cx, men: &[NightGamePlayer]) -> Vec<Seg> {
    let mut cell = vec![];
    for m in men {
        if !cell.is_empty() {
            cell.push(dim(", "));
        }
        let look = if m.counts {
            Style::default()
        } else {
            tone::dim()
        };
        let mut name = cx.name(&m.player, look);
        name.text = surname(&m.player.name);
        cell.push(name);
        if let Some(p) = m.points {
            cell.push(if m.counts {
                bold(format!(" {}", num(Some(p), 1)))
            } else {
                dim(format!(" {}", num(Some(p), 1)))
            });
        } else if let Some(h) = &m.health {
            cell.push(warn(format!(" {}", brief(h))));
        }
    }
    cell
}

/// His name without the first word of it: "Jackson Jr.", "Wembanyama".
fn surname(name: &str) -> String {
    match name.split_once(' ') {
        Some((_, rest)) => rest.to_string(),
        None => name.to_string(),
    }
}

// ---------------------------------------------------------------------------
// news
// ---------------------------------------------------------------------------

pub(crate) async fn news(cx: &Cx, args: &[String]) {
    let league = args.iter().any(|a| a == "--league");
    if let Some(f) = args.iter().find(|a| a.starts_with('-') && *a != "--league") {
        return cx.print(vec![err(
            "news",
            format!("no flag {f}: help news lists them"),
        )]);
    }
    let q = args
        .iter()
        .filter(|a| *a != "--league")
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let team = cx.cwd_team().filter(|_| !league);
    if q.is_empty() {
        let reading = match &team {
            Some(t) => format!("the news on {}", t.name),
            None => "the league's news".to_string(),
        };
        let whose = match &team {
            Some(_) => "your roster",
            None => "the league",
        };
        if let Some(n) = read::<NewsRead>(cx, "news", team.as_ref(), json!({}), &reading).await {
            cx.print(news_list(cx, &n, whose));
        }
        return;
    }
    let Some(p) = name_player(cx, "news", &q).await else {
        return;
    };
    let query = match (p.nba_id, p.espn_id) {
        (Some(id), _) => json!({ "player": id }),
        (None, Some(id)) => json!({ "espn_id": id }),
        _ => return cx.print(vec![err("news", format!("{} has no news kept", p.name))]),
    };
    let reading = format!("the news on {}", p.name);
    if let Some(n) = read::<NewsRead>(cx, "news", None, query, &reading).await {
        cx.print(player_news(cx, &n, &Who::from(&p)));
    }
}

fn who(p: &NewsPlayer) -> Who {
    Who {
        name: p.name.clone(),
        nba_id: p.nba_id,
        espn_id: None,
    }
}

/// The latest items, a line each, newest first.
fn news_list(cx: &Cx, n: &NewsRead, whose: &str) -> Doc {
    if n.items.is_empty() {
        return vec![note(format!("nothing lately on {whose}"))];
    }
    let mut t = Table::headed(&["WHEN", "PLAYER", "", "SOURCE"]);
    for i in &n.items {
        let player = i.players.first();
        t = t.row(vec![
            vec![dim(i.at.clone().unwrap_or_default())],
            player
                .map(|p| cx.name(&who(p), Style::default()))
                .into_iter()
                .collect(),
            vec![headline(i, tone::mid())],
            vec![dim(i.source.clone())],
        ]);
    }
    let mut doc = vec![para(vec![dim(format!(
        "the latest on {whose} · news <player> reads one in full"
    ))])];
    if t.fits(cx.st(|s| s.cols)) {
        doc.push(Block::Table(t));
    } else {
        // The headline names him: whole, it says more than cut beside his name.
        doc.extend(n.items.iter().map(item_line));
    }
    doc
}

/// "1:00P  Wembanyama (calf) questionable for Wednesday  Rotowire"
fn item_line(i: &NewsItem) -> Block {
    para(vec![
        acc(i.at.clone().unwrap_or_default()),
        plain("  "),
        headline(i, tone::plain()),
        dim(format!("  {}", i.source)),
    ])
}

/// The item's headline, linked to where it was published.
fn headline(i: &NewsItem, look: Style) -> Seg {
    let web = |u: &&String| u.starts_with("https://") || u.starts_with("http://");
    Seg::new(i.headline.clone(), look).linked(i.url.as_ref().filter(web).cloned())
}

/// Whether he plays, then his latest items in full.
fn player_news(cx: &Cx, n: &NewsRead, p: &Who) -> Doc {
    let mut head = vec![cx.name(p, tone::bold())];
    if let Some(v) = &n.verdict {
        let look = match v.word.as_str() {
            "available" | "probable" => up(v.word.clone()),
            "out" => down(v.word.clone()),
            _ => warn(v.word.clone()),
        };
        head.push(plain("  "));
        head.push(look);
        if let Some(d) = &v.day {
            head.push(plain(format!(" {d}")));
        }
        let more = [
            v.why.clone(),
            v.back.as_ref().map(|b| format!("back {b}")),
            v.source.clone(),
            v.since.as_ref().map(|s| format!("since {s}")),
        ];
        for m in more.into_iter().flatten() {
            head.push(dim(format!(" · {m}")));
        }
    }
    let mut doc = vec![para(head)];
    if n.items.is_empty() {
        doc.push(note("nothing written about him lately"));
    }
    for i in &n.items {
        doc.push(item_line(i));
        if let Some(b) = i.body.as_ref().filter(|b| !b.is_empty()) {
            doc.push(Block::Para {
                segs: vec![dim(b.clone())],
                indent: 4,
            });
        }
    }
    doc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn free_agents_are_asked_in_any_order() {
        let all = FaAsk {
            day: Some("thu".into()),
            pos: Some("C".into()),
            n: Some(5),
            status: Some("waivers"),
        };
        assert_eq!(fa_ask(&words("thu --pos C --n 5 --waivers")).unwrap(), all);
        assert_eq!(fa_ask(&words("--waivers --n=5 C thu")).unwrap(), all);
        assert_eq!(fa_ask(&[]).unwrap(), FaAsk::default());
        assert_eq!(
            fa_ask(&words("pg/sf 20")).unwrap(),
            FaAsk {
                pos: Some("pg/sf".into()),
                n: Some(20),
                ..Default::default()
            }
        );
        for (line, why) in [
            ("--pos", "--pos needs a position"),
            ("--pos --free", "--pos needs a position"),
            ("--n lots", "--n takes how many"),
            ("--n 0", "--n takes how many"),
            ("--free --waivers", "not both"),
            ("--hot", "no flag --hot"),
            ("thu fri", "don't know \"fri\""),
        ] {
            let said = fa_ask(&words(line)).unwrap_err();
            assert!(said.contains(why), "{line}: {said}");
        }
    }

    #[test]
    fn stats_read_as_their_kind() {
        let rate = Category {
            is_rate: true,
            ..Default::default()
        };
        assert_eq!(stat(&rate, 0.4811), ".481");
        assert_eq!(stat(&rate, 1.0), "1.000");
        let sum = Category::default();
        assert_eq!(stat(&sum, 212.0), "212");
        assert_eq!(stat(&sum, 1034.5), "1,034.5");
    }

    #[test]
    fn ages() {
        assert_eq!(ago(130), "2 min");
        assert_eq!(ago(7300), "2 h");
    }
}
