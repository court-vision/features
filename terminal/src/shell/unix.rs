//! The names a Unix shell has for what the terminal does (James, 2026-12-23: "any other clever and
//! intuitive uses of existing commands like we do for cd, ls, and cat"). A name is here only where it
//! means the same thing: `top` keeps what is running on the screen, `rm` lets go for good, `at` does
//! something on a later day. Most stand for a command of the shell's own ([`meant`]) and take what it
//! takes; the writes print their plan and ask, whatever they were called. What follows a `|` is in
//! `pipe.rs`.

use ratatui::style::Style;
use serde_json::json;

use super::cmds::{self, name_player, num, read_stats, read_team};
use super::data::{Leader, LogRead, MatchupRead, PickupsRead, TeamWeek, WeekDay, WhereRead, Who};
use super::paths::{fold, is_mode, match_players, week_path, ArgKind, MODES};
use super::print::{
    bold, dim, down, err, live, mid, note, plain, up, warn, Block, Doc, Seg, Table,
};
use super::team::{day_of, my_team, para, read, remarks, REMARK};
use super::{watch, writes, Cx, Fut};

/// Each name, what Tab completes after it, what follows it, and its line in `help`.
pub(crate) const NAMES: [(&str, ArgKind, &str, &str); 16] = [
    (
        "top",
        ArgKind::None,
        "",
        "the matchup, kept up to date on the screen: matchup --watch",
    ),
    (
        "tail",
        ArgKind::Plays,
        " [-f] [team | player] [-n 10]",
        "the last plays; -f follows those to come",
    ),
    (
        "watch",
        ArgKind::Command,
        " <command>",
        "a command, run again each time the scores change",
    ),
    (
        "who",
        ArgKind::None,
        "",
        "who is on the court now, yours and theirs",
    ),
    (
        "mv",
        ArgKind::Roster,
        " <player> <spot | bench | ir | player> [-f | --dry]",
        "a player to another spot, or in another's place",
    ),
    (
        "rm",
        ArgKind::Roster,
        " <player> [-f | --dry]",
        "let a player go: drop (-f doesn't ask)",
    ),
    (
        "chmod",
        ArgKind::Roster,
        " -w | +w <player> [-f | --dry]",
        "-w: nothing drops him (protect); +w: he can be dropped again",
    ),
    (
        "at",
        ArgKind::Words {
            days: true,
            words: &[],
            flags: &[],
        },
        " <day> <command>",
        "a command on another day: at thu add <player> schedules him",
    ),
    ("atq", ArgKind::None, "", "the pickups scheduled: pickups"),
    (
        "atrm",
        ArgKind::None,
        " <player> [-f | --dry]",
        "call a scheduled pickup off: cancel",
    ),
    (
        "diff",
        ArgKind::Player,
        " <player> <player> | <day> <day>",
        "two players side by side, or what changes between two days' lineups",
    ),
    (
        "df",
        ArgKind::None,
        "",
        "the room left: adds, roster spots, IR, tonight's lineup",
    ),
    (
        "git",
        ArgKind::Words {
            days: false,
            words: &[
                ("log", "the moves made lately, and by what"),
                ("status", "the moves worth making today"),
            ],
            flags: &[],
        },
        " log [-5] | status",
        "log: the moves made lately, and by what; status: those worth making today",
    ),
    (
        "whereis",
        ArgKind::Player,
        " <player>",
        "who in your league has a player, or that he is free",
    ),
    (
        "less",
        ArgKind::Player,
        " <player>",
        "a player's season full screen: view",
    ),
    ("man", ArgKind::Command, " [command]", "help"),
];

pub(crate) fn knows(name: &str) -> bool {
    NAMES.iter().any(|(n, ..)| *n == name)
}

/// The shell's own command a line stands for, when that is all its name is.
pub(crate) fn meant(words: &[String]) -> Option<Vec<String>> {
    let (name, args) = words.split_first()?;
    let of = |command: &str, args: Vec<String>| {
        let mut out = vec![command.to_string()];
        out.extend(args);
        Some(out)
    };
    match fold(name).as_str() {
        "top" => of("matchup", [args, &["--watch".to_string()]].concat()),
        "tail" => of("plays", tail(args)),
        "rm" => of("drop", forced(args)),
        "chmod" => {
            let (mode, rest): (Vec<_>, Vec<_>) = args.iter().cloned().partition(|w| is_mode(w));
            match &mode[..] {
                [one] if one == MODES[0].0 => of("protect", forced(&rest)),
                [_] => of("unprotect", forced(&rest)),
                _ => None,
            }
        }
        "atq" => of("pickups", args.to_vec()),
        "atrm" => of("cancel", forced(args)),
        "less" => of("view", args.to_vec()),
        "man" => of("help", args.to_vec()),
        "git" if args.first().is_some_and(|a| fold(a) == "status") => {
            of("today", args[1..].to_vec())
        }
        _ => None,
    }
}

/// The write a line makes, however it is named, unless it only says what it would do.
pub(crate) fn sends(words: &[String]) -> Option<String> {
    if words.iter().any(|w| w == "--dry") {
        return None;
    }
    let own = meant(words).unwrap_or(words.to_vec());
    let name = fold(own.first()?);
    match name.as_str() {
        "at" => sends(own.get(2..)?),
        "swap" | "start" | "bench" | "ir" | "auto" | "add" | "drop" | "cancel" | "mv"
        | "protect" | "unprotect" => Some(fold(&words[0])),
        _ => None,
    }
}

/// A write's words with `rm`'s flags as the writes take them: `-f` (`-rf`) is `-y`.
fn forced(args: &[String]) -> Vec<String> {
    let force = |w: &String| matches!(w.as_str(), "-f" | "-rf" | "-fr" | "--force");
    args.iter()
        .map(|w| if force(w) { "-y".into() } else { w.clone() })
        .collect()
}

/// `tail`'s words as `plays` takes them: the last ten and no more, unless `-f` follows. The file it
/// ends with needs no naming: `tail -f plays` is `tail -f`.
fn tail(args: &[String]) -> Vec<String> {
    let follow = |w: &&String| matches!(w.as_str(), "-f" | "-F" | "--follow");
    let mut out: Vec<String> = args
        .iter()
        .filter(|w| !follow(w) && fold(w) != "plays")
        // `tail -5` is `tail -n 5`.
        .map(|w| match w.strip_prefix('-').map(str::parse::<usize>) {
            Some(Ok(n)) => format!("-n{n}"),
            _ => w.clone(),
        })
        .collect();
    if !out.iter().any(|w| w.starts_with("-n")) {
        out.push("-n10".into());
    }
    if !args.iter().any(|w| follow(&w)) {
        out.push("--once".into());
    }
    out
}

/// Words as a line that reads back as them: one with a space, a `|` or a `&&` in it is quoted (a
/// name, a question, a line for `watch`).
pub(crate) fn line_of(words: &[String]) -> String {
    let quoted = words.iter().map(|w| {
        let w = w.replace(['\r', '\n'], " ");
        let apart = |c: char| c.is_whitespace() || c == '|';
        let whole = !w.is_empty() && !w.contains(apart) && !w.contains("&&");
        if whole && !w.starts_with(['"', '\'']) {
            w
        } else if w.contains('"') {
            format!("'{w}'")
        } else {
            format!("\"{w}\"")
        }
    });
    quoted.collect::<Vec<_>>().join(" ")
}

/// Where the command a line really runs starts, in bytes: after `watch`, and after `at` and its day.
/// Tab completes that one.
pub(crate) fn inner_start(line: &str) -> usize {
    let mut at = line.len() - line.trim_start().len();
    loop {
        let rest = &line[at..];
        let after = |from: usize| {
            let word = rest[from..].find(char::is_whitespace)? + from;
            let gap = rest[word..].len() - rest[word..].trim_start().len();
            Some((fold(&rest[from..word]), word + gap))
        };
        let Some((name, mut next)) = after(0) else {
            return at;
        };
        if name == "at" {
            match after(next) {
                Some((_, n)) => next = n,
                None => return at,
            }
        } else if name != "watch" {
            return at;
        }
        at += next;
    }
}

pub(crate) fn run(cx: Cx, words: Vec<String>) -> Fut<()> {
    Box::pin(async move {
        if let Some(own) = meant(&words) {
            return cmds::run_line(cx, line_of(&own)).await;
        }
        let args = &words[1..];
        match fold(&words[0]).as_str() {
            "watch" => watch::command(&cx, args).await,
            "who" => who(&cx, args).await,
            "mv" => mv(&cx, args).await,
            "at" => at(&cx, args).await,
            "diff" => diff(&cx, args).await,
            "df" => df(&cx, args).await,
            "whereis" => whereis(&cx, &args.join(" ")).await,
            "chmod" => cx.print(vec![err(
                "chmod",
                "-w <player> so nothing drops him, +w <player> so he can be dropped again",
            )]),
            "git" if args.first().is_some_and(|a| fold(a) == "log") => {
                git_log(&cx, &args[1..]).await
            }
            _ => {
                let what = args.first().map_or(String::new(), |a| format!(" {a}"));
                cx.print(vec![err(
                    "git",
                    format!(
                        "git{what} means nothing here: git log is the moves made, git status those worth making"
                    ),
                )]);
            }
        }
    })
}

fn too_many(cx: &Cx, cmd: &str, args: &[String]) -> bool {
    if let Some(w) = args.first() {
        let why = format!("don't know \"{w}\": {cmd} takes nothing after it");
        cx.print(vec![err(cmd, why)]);
    }
    !args.is_empty()
}

/// `at thu add sochan`: the command, run as if the prompt were in that day's folder.
async fn at(cx: &Cx, args: &[String]) {
    let Some(team) = my_team(cx, "at") else {
        return;
    };
    let Some((day, line)) = args.split_first() else {
        let why = "when, and what? at thu add <player> (atq lists what is scheduled)";
        return cx.print(vec![err("at", why)]);
    };
    if line.is_empty() {
        let why = format!("{day} what? at {day} add <player>, or any command for that day");
        return cx.print(vec![err("at", why)]);
    }
    let Ok(day) = day_of(cx, "at", &team, Some(day)).await else {
        return;
    };
    let folder = week_path(&team.slug, day.as_ref().map(|d| d.key.as_str()));
    cmds::run_line(cx.in_folder(folder), line_of(line)).await;
}

/// `mv <player> <where>`: the write that puts him there.
async fn mv(cx: &Cx, args: &[String]) {
    let args = forced(args);
    let (flags, words): (Vec<String>, Vec<String>) =
        args.into_iter().partition(|w| w.starts_with('-'));
    let Some((to, who)) = words.split_last().filter(|(_, who)| !who.is_empty()) else {
        let why = "who, and where? mv wembanyama bench";
        return cx.print(vec![err("mv", why)]);
    };
    let hand = |command: &str, words: &[String]| {
        let line = [&[command.to_string()], words, &flags[..]].concat();
        cmds::run_line(cx.clone(), line_of(&line))
    };
    let spot = fold(to);
    match spot.as_str() {
        "bench" | "be" | "bn" => return hand("bench", who).await,
        "ir" | "il" => return hand("ir", who).await,
        _ => {}
    }
    let Some(team) = my_team(cx, "mv") else {
        return;
    };
    let Ok(day) = day_of(cx, "mv", &team, None).await else {
        return;
    };
    let Some(week) = read_team(cx, &team, "mv").await else {
        return;
    };
    let on = |d: &&WeekDay| day.as_ref().map_or(d.today, |t| t.index == d.index);
    let seats = week.days.iter().find(on).map(|d| &d.lineup[..]);
    let same = |slot: &str| {
        let slot = fold(slot);
        slot == spot || (slot == "ut" && spot == "util") || (slot == "util" && spot == "ut")
    };
    let there: Vec<_> = seats
        .unwrap_or_default()
        .iter()
        .filter(|s| same(&s.slot))
        .collect();
    if there.is_empty() {
        // No spot is called that: another player, whose spot he takes.
        return hand("swap", &words).await;
    }
    if there.iter().any(|s| s.player.is_none()) {
        let line = [who, &flags[..]].concat();
        return writes::into_spot(cx, &line, &there[0].slot).await;
    }
    let held: Vec<String> = there
        .iter()
        .filter_map(|s| Some(s.player.as_ref()?.name.clone()))
        .collect();
    match &held[..] {
        [one] => {
            let line = [who.join(" "), one.clone()];
            hand("swap", &line).await
        }
        _ => {
            let why = format!(
                "{} is {}: mv {} and the one whose place he takes",
                to.to_uppercase(),
                held.join(", "),
                who.join(" ")
            );
            cx.print(vec![err("mv", why)]);
        }
    }
}

/// `who`: everyone of the matchup whose game is on, with his points so far.
async fn who(cx: &Cx, args: &[String]) {
    let Some(team) = my_team(cx, "who").filter(|_| !too_many(cx, "who", args)) else {
        return;
    };
    let query = json!({ "day": null });
    let Some(m) = read::<MatchupRead>(cx, "matchup", Some(&team), query, "who is on").await else {
        return;
    };
    let Some(day) = &m.day else {
        return cx.print(vec![note("today isn't in this week's matchup")]);
    };
    let mut t = Table::headed(&["", "PLAYER", "GAME", ">FPTS", ""]);
    for mine in [true, false] {
        for r in &day.rows {
            let man = if mine { &r.you } else { &r.opp };
            let Some(man) = man else { continue };
            let Some(game) = man.game.as_ref().filter(|g| g.state == "live") else {
                continue;
            };
            let points = num(man.points, 1);
            t = t.row(vec![
                vec![if mine { mid("you") } else { dim("them") }],
                vec![cx.name(&man.player, Style::default())],
                vec![live(game.text.clone())],
                vec![if man.counts {
                    bold(points)
                } else {
                    dim(points)
                }],
                vec![dim(if man.counts { "" } else { "on the bench" })],
            ]);
        }
    }
    if !t.rows.is_empty() {
        return cx.print(vec![Block::Table(t)]);
    }
    cx.print(vec![note(match (day.you.to_play, day.opp.to_play) {
        (0, 0) => "nobody is on, and today's games are over for both of you".to_string(),
        (you, opp) => {
            format!("nobody is on now · still to play today: {you} of yours, {opp} of theirs")
        }
    })]);
}

/// `git log`: the changes made to the team lately, newest first, a line for each player of one.
async fn git_log(cx: &Cx, args: &[String]) {
    let Some(team) = my_team(cx, "git") else {
        return;
    };
    let mut n: Option<usize> = None;
    for w in args {
        // `-5`, `-n5`, `-n 5`, and `--oneline`, which it is already.
        let digits = w.trim_start_matches("-n").trim_start_matches('-');
        if w == "-n" || w == "--oneline" {
            continue;
        }
        n = match digits.parse() {
            Ok(n) if n > 0 => Some(n),
            _ => return cx.print(vec![err("git", format!("how many is \"{w}\"? git log -5"))]),
        };
    }
    // As many as the server lists.
    let query = json!({ "n": n.map(|n| n.min(100)) });
    let read = read::<LogRead>(cx, "log", Some(&team), query, "the moves made lately");
    let Some(log) = read.await else {
        return;
    };
    let mut doc = vec![];
    // One row a move, or on a narrow screen as git's own log: the move's head, then who went where.
    let mut t = Table::plain();
    let mut narrow: Doc = vec![];
    for e in &log.entries {
        let id = dim(e.id.clone());
        let at = mid(e.at.clone().unwrap_or_default());
        let by = plain(e.by.clone());
        let mut said: Vec<Vec<Seg>> = vec![];
        if let Some(day) = &e.day {
            said.push(vec![dim(format!("for {day}"))]);
        }
        match (e.ok, e.why.as_deref()) {
            (false, why) => said.push(vec![down(format!(
                "not made: {}",
                why.unwrap_or("it failed")
            ))]),
            (true, Some(why)) => said.push(vec![dim(why)]),
            _ => {}
        }
        let mut head = vec![id.clone(), plain("  "), at.clone(), plain("  "), by.clone()];
        for part in &said {
            head.push(dim(" · "));
            head.extend(part.iter().cloned());
        }
        narrow.push(para(head));
        for (i, m) in e.moves.iter().enumerate() {
            let mark = match m.action.as_str() {
                "start" => up("↑"),
                "add" => up("+"),
                "bench" => down("↓"),
                "drop" => down("−"),
                _ => dim("→"),
            };
            let spots = match (&m.from_slot, &m.to_slot) {
                (Some(a), Some(b)) => format!("{a} → {b}"),
                _ => String::new(),
            };
            let who = Who {
                name: m.name.clone(),
                nba_id: m.nba_id,
                espn_id: None,
            };
            let who = vec![mark, plain(" "), cx.name(&who, Style::default())];
            let why = m.why.iter().map(|w| vec![dim(w.clone())]);
            let (first, about) = match i {
                0 => (
                    [vec![id.clone()], vec![at.clone()], vec![by.clone()]],
                    remarks(said.iter().cloned().chain(why.clone()).collect()),
                ),
                _ => ([vec![], vec![], vec![]], remarks(why.clone().collect())),
            };
            let row = first.into_iter();
            t = t.row(
                row.chain([who.clone(), vec![dim(spots.clone())], about])
                    .collect(),
            );
            let mut segs = who;
            for part in [vec![dim(spots)], remarks(why.collect())] {
                if part.iter().any(|s| !s.text.is_empty()) {
                    segs.push(plain("  "));
                    segs.extend(part);
                }
            }
            narrow.push(Block::Para { segs, indent: 4 });
        }
    }
    let t = t.tail(REMARK);
    if t.rows.is_empty() {
        doc.push(note(format!("no moves made since {}", log.since)));
    } else if cx.piped() || t.fits(cx.st(|s| s.cols)) {
        doc.push(Block::Table(t));
    } else {
        doc.extend(narrow);
    }
    if log.more {
        doc.push(note(format!(
            "older ones: git log -{}",
            2 * log.entries.len().max(1)
        )));
    }
    if !log.espn_read {
        doc.push(note(
            "ESPN's own list couldn't be read: a move made in its app may be missing",
        ));
    }
    cx.print(doc);
}

/// `whereis`: who in the league has a player.
async fn whereis(cx: &Cx, q: &str) {
    let Some(team) = my_team(cx, "whereis") else {
        return;
    };
    let Some(who) = name_player(cx, "whereis", q).await else {
        return;
    };
    let query = json!({ "player": who.nba_id, "espn_id": who.espn_id });
    let doing = format!("who has {}", who.name);
    let Some(w) = read::<WhereRead>(cx, "whereis", Some(&team), query, &doing).await else {
        return;
    };
    let last = who.name.split(' ').next_back().unwrap_or("").to_lowercase();
    let mut line = vec![
        cx.name(&(&who).into(), super::print::tone::bold()),
        dim(w.nba_team.map_or(String::new(), |t| format!(" {t}"))),
        dim("  "),
    ];
    match w.place.as_str() {
        "yours" => line.push(up("yours")),
        "taken" => line.push(plain(w.holder.unwrap_or("another team".into()))),
        "waivers" => {
            line.push(warn("on waivers"));
            line.push(dim(w
                .until
                .map_or(String::new(), |d| format!(" until {d}"))));
        }
        _ => {
            line.push(up("free"));
            line.push(dim(format!(" · add {last}")));
        }
    }
    cx.print(vec![para(line)]);
}

/// `df`: what is used of the adds, the roster, IR and tonight's lineup, and what is left.
async fn df(cx: &Cx, args: &[String]) {
    let args: Vec<String> = args.iter().filter(|a| *a != "-h").cloned().collect();
    let Some(team) = my_team(cx, "df").filter(|_| !too_many(cx, "df", &args)) else {
        return;
    };
    let Some(week) = read_team(cx, &team, "df").await else {
        return;
    };
    let read = read::<PickupsRead>(cx, "pickups", Some(&team), json!({}), "the adds left");
    let Some(p) = read.await else {
        return;
    };
    let mut t = Table::headed(&["", ">SIZE", ">USED", ">AVAIL", ">USE%", ""]);
    let row = |what: &str, size: Option<i64>, used: i64, left: Option<i64>, said: &str| {
        let count = |n: Option<i64>| plain(n.map_or("·".into(), |n| n.to_string()));
        let share = size.filter(|s| *s > 0).map(|s| 100 * used / s);
        let avail = match left {
            Some(n) if n > 0 => up(n.to_string()),
            n => count(n),
        };
        vec![
            vec![mid(what)],
            vec![count(size)],
            vec![plain(used.to_string())],
            vec![avail],
            vec![dim(share.map_or(String::new(), |s| format!("{s}%")))],
            vec![dim(said)],
        ]
    };
    if let Some(a) = &p.adds {
        let waiting = match a.scheduled {
            Some(n) if n > 0 => format!("this week, {n} scheduled"),
            _ => "this week".to_string(),
        };
        t = t.row(match a.kind.as_str() {
            "total" => row("adds", a.total, a.used, a.left, &waiting),
            "none" => row("adds", None, a.used, None, "no limit"),
            _ => row("adds", None, a.used, a.season_left, "left this season"),
        });
    }
    let today = week.days.iter().find(|d| d.today).or(week.days.last());
    if let Some(d) = today {
        let of = |ir: bool| {
            let seats = d.lineup.iter().filter(|s| (s.slot == "IR") == ir);
            let size = seats.clone().count() as i64;
            (size, seats.filter(|s| s.player.is_some()).count() as i64)
        };
        let (size, used) = of(false);
        t = t.row(row("roster", Some(size), used, Some(size - used), "spots"));
        let (size, used) = of(true);
        if size > 0 {
            t = t.row(row("ir", Some(size), used, Some(size - used), "spots"));
        }
        let starts = d.lineup.iter().filter(|s| s.active);
        let size = starts.clone().count() as i64;
        let plays = |g: &str| !matches!(g, "none" | "out" | "dnp");
        let used = starts
            .filter(|s| s.game.as_ref().is_some_and(|g| plays(&g.state)))
            .count() as i64;
        let when = format!("starters with a game, {}", d.label);
        t = t.row(row("lineup", Some(size), used, Some(size - used), &when));
    }
    cx.print(vec![Block::Table(t)]);
}

/// `diff`: two days' lineups, else two players.
async fn diff(cx: &Cx, args: &[String]) {
    if let [a, b] = args {
        let day = |w: &str| {
            let w = fold(w.trim_end_matches('/'));
            let near = matches!(w.as_str(), "today" | "tonight" | "tomorrow" | "yesterday");
            let named = cx
                .read_week()
                .is_some_and(|w2| w2.days.iter().any(|d| d.key == w));
            near || named
                || matches!(
                    w.as_str(),
                    "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun"
                )
        };
        if day(a) && day(b) {
            return diff_days(cx, a, b).await;
        }
    }
    let Some((a, b)) = two_names(cx, args).await else {
        return cx.print(vec![err(
            "diff",
            "two players, or two days: diff wembanyama jokic, diff tue wed (a comma or quotes keep a long name whole)",
        )]);
    };
    let Some(one) = name_player(cx, "diff", &a).await else {
        return;
    };
    let Some(two) = name_player(cx, "diff", &b).await else {
        return;
    };
    let (Some(x), Some(y)) = (read_stats(cx, &one).await, read_stats(cx, &two).await) else {
        return;
    };
    let last = |n: &str| n.split(' ').skip(1).collect::<Vec<_>>().join(" ");
    let head = |n: &str| {
        Some(last(n))
            .filter(|l| !l.is_empty())
            .unwrap_or(n.to_string())
    };
    let mut t = Table::headed(&[
        "",
        &format!(">{}", head(&x.name)),
        &format!(">{}", head(&y.name)),
        ">",
    ]);
    let recent = |s: &crate::data::PlayerStats| {
        let mut logs: Vec<_> = s.game_logs.iter().collect();
        logs.sort_by(|a, b| b.date.cmp(&a.date));
        let five: Vec<f64> = logs.iter().take(5).map(|g| g.fpts).collect();
        (!five.is_empty()).then(|| five.iter().sum::<f64>() / five.len() as f64)
    };
    let share = |made: Option<f64>, tried: Option<f64>| {
        tried
            .filter(|n| *n > 0.0)
            .and_then(|n| Some(100.0 * made? / n))
    };
    let (a, b) = (&x.avg_stats, &y.avg_stats);
    let rows: [(&str, Option<f64>, Option<f64>); 13] = [
        ("FPTS", Some(a.avg_fpts), Some(b.avg_fpts)),
        ("last 5", recent(&x), recent(&y)),
        (
            "games",
            Some(x.games_played.into()),
            Some(y.games_played.into()),
        ),
        ("MIN", Some(a.avg_minutes), Some(b.avg_minutes)),
        ("PTS", Some(a.avg_points), Some(b.avg_points)),
        ("REB", Some(a.avg_rebounds), Some(b.avg_rebounds)),
        ("AST", Some(a.avg_assists), Some(b.avg_assists)),
        ("STL", Some(a.avg_steals), Some(b.avg_steals)),
        ("BLK", Some(a.avg_blocks), Some(b.avg_blocks)),
        ("TO", Some(a.avg_turnovers), Some(b.avg_turnovers)),
        (
            "FG%",
            share(a.avg_fgm, a.avg_fga),
            share(b.avg_fgm, b.avg_fga),
        ),
        (
            "FT%",
            share(a.avg_ftm, a.avg_fta),
            share(b.avg_ftm, b.avg_fta),
        ),
        ("3PM", Some(a.avg_fg3m), Some(b.avg_fg3m)),
    ];
    for (name, a, b) in rows {
        let places = usize::from(name != "games");
        let by = a.zip(b).map(|(a, b)| a - b).unwrap_or(0.0);
        let even = by.abs() < 0.05;
        // Fewer turnovers are the better.
        let first = if name == "TO" { by < 0.0 } else { by > 0.0 };
        let lead = match (even, first) {
            (true, _) => Leader::Tie,
            (_, true) => Leader::You,
            _ => Leader::Opp,
        };
        let side = |v: Option<f64>, leads: bool| {
            let v = num(v, places);
            vec![if leads { up(v) } else { plain(v) }]
        };
        let gap = match even {
            true => dim("="),
            false => dim(format!(
                "{}{:.*}",
                if by > 0.0 { "+" } else { "−" },
                places,
                by.abs()
            )),
        };
        t = t.row(vec![
            vec![if name == "FPTS" {
                bold(name)
            } else {
                mid(name)
            }],
            side(a, lead == Leader::You),
            side(b, lead == Leader::Opp),
            vec![gap],
        ]);
    }
    let who = |p: &super::paths::ShellPlayer| {
        let about = [p.pos.clone(), p.team.clone()];
        let about: Vec<String> = about
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
        [
            cx.name(&p.into(), super::print::tone::bold()),
            dim(format!(" {}", about.join(" · "))),
        ]
    };
    let mut line: Vec<Seg> = who(&one).into();
    line.push(dim("  v  "));
    line.extend(who(&two));
    cx.print(vec![para(line), Block::Table(t)]);
}

/// The two names of a line: parted by a comma or quotes, a word each, or where each side names one
/// player of the week.
async fn two_names(cx: &Cx, args: &[String]) -> Option<(String, String)> {
    let line = args.join(" ");
    if let Some((a, b)) = line.split_once(',') {
        let (a, b) = (a.trim(), b.trim());
        return (!a.is_empty() && !b.is_empty()).then(|| (a.to_string(), b.to_string()));
    }
    if let [a, b] = args {
        return Some((a.clone(), b.clone()));
    }
    if let (Some(team), None) = (cx.cwd_team(), cx.read_week()) {
        let _ = cx.week(team.id).await;
    }
    let players = cx.players();
    let cuts = 1..args.len();
    let cut = |k: usize| (args[..k].join(" "), args[k..].join(" "));
    let known = |q: &str| match_players(&players, q).len();
    let score = |k: &usize| {
        let (a, b) = cut(*k);
        let whole = |q: &str| players.iter().any(|p| fold(&p.name) == fold(q));
        // Whole names first, then names of one player each, then as many words on one side as the other.
        let fits = |q: &str| 3 * usize::from(whole(q)) + usize::from(known(q) == 1);
        let odd = (2 * k).abs_diff(args.len());
        (fits(&a) + fits(&b), usize::MAX - odd)
    };
    cuts.max_by_key(score).map(cut)
}

/// What a day's lineup does otherwise than another's: who starts, who sits, who moves.
async fn diff_days(cx: &Cx, a: &str, b: &str) {
    let Some(team) = my_team(cx, "diff") else {
        return;
    };
    let Some(week) = read_team(cx, &team, "diff").await else {
        return;
    };
    let mut days: Vec<&WeekDay> = vec![];
    for w in [a, b] {
        let word = w.trim_end_matches('/');
        let Ok(day) = day_of(cx, "diff", &team, Some(word)).await else {
            return;
        };
        days.extend(day.and_then(|t| week.days.iter().find(|d| d.index == t.index)));
    }
    let [from, to] = days[..] else { return };
    cx.print(lineups_apart(cx, &week, from, to));
}

fn lineups_apart(cx: &Cx, week: &TeamWeek, from: &WeekDay, to: &WeekDay) -> super::print::Doc {
    let name = |d: &WeekDay| d.label.clone();
    let head = vec![
        plain("  "),
        bold(name(from)),
        dim(" → "),
        bold(name(to)),
        dim(format!(" · {}", week.you.name)),
    ];
    let seat = |d: &WeekDay, who: &str| {
        let on = |s: &&super::data::Seat| s.player.as_ref().is_some_and(|p| p.name == who);
        d.lineup.iter().find(on).map(|s| (s.slot.clone(), s.active))
    };
    let label = |d: &WeekDay| d.key.to_uppercase();
    let mut t = Table::headed(&["", "PLAYER", &label(from), &label(to), "GAME"]);
    // Everyone on either day, as the later one has them.
    let men = to.lineup.iter().chain(from.lineup.iter().filter(|s| {
        s.player
            .as_ref()
            .is_some_and(|p| seat(to, &p.name).is_none())
    }));
    for s in men {
        let Some(who) = &s.player else { continue };
        let (was, is) = (seat(from, &who.name), seat(to, &who.name));
        if was.as_ref().map(|s| &s.0) == is.as_ref().map(|s| &s.0) {
            continue;
        }
        let starts = |s: &Option<(String, bool)>| s.as_ref().is_some_and(|s| s.1);
        let mark = match (starts(&was), starts(&is)) {
            (false, true) => up("+"),
            (true, false) => down("−"),
            _ => dim("→"),
        };
        let slot = |s: &Option<(String, bool)>| match s {
            Some((slot, true)) => plain(slot.clone()),
            Some((slot, false)) => dim(slot.clone()),
            None => dim("·"),
        };
        let game = s.game.as_ref().filter(|_| is.is_some());
        let game = game.map_or(String::new(), |g| match g.state.as_str() {
            "none" => "no game".into(),
            _ => g.text.clone(),
        });
        t = t.row(vec![
            vec![mark],
            vec![cx.name(who, Style::default())],
            vec![slot(&was)],
            vec![slot(&is)],
            vec![dim(game)],
        ]);
    }
    if t.rows.is_empty() {
        return vec![Block::Line(head), note("the same lineup both days")];
    }
    vec![Block::Line(head), Block::Table(t)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::paths::tokenize;

    fn own(line: &str) -> String {
        meant(&tokenize(line)).map_or("-".into(), |w| line_of(&w))
    }

    #[test]
    fn names_stand_for_the_shells_own_commands() {
        for (typed, runs) in [
            ("top", "matchup --watch"),
            ("tail", "plays -n10 --once"),
            ("tail -5 spurs", "plays -n5 spurs --once"),
            ("tail -f", "plays -n10"),
            (
                "tail -f wembanyama threes -n 20",
                "plays wembanyama threes -n 20",
            ),
            ("rm \"Josh Hart\"", "drop \"Josh Hart\""),
            ("rm -rf hart", "drop -y hart"),
            ("atq", "pickups"),
            ("atrm sochan -f", "cancel sochan -y"),
            ("git status", "today"),
            ("man fa", "help fa"),
            ("less wembanyama", "view wembanyama"),
            ("git push", "-"),
            ("mv hart bench", "-"),
        ] {
            assert_eq!(own(typed), runs, "{typed}");
        }
    }

    #[test]
    fn tab_completes_the_command_a_line_runs() {
        for (line, at) in [
            ("fa thu", 0),
            ("at th", 0),
            ("at thu ad", 7),
            ("watch gam", 6),
            ("watch at thu ca", 13),
            (" at  thu  add co", 10),
        ] {
            assert_eq!(inner_start(line), at, "{line}");
        }
    }
}
