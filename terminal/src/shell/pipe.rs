//! A line's pipes: `fa | grep C | head -5`. The first command runs as it does into another program
//! (nobody to ask, nothing redrawn) and what it prints is kept; `grep`, `sort`, `head`, `tail` and
//! `wc` then work on that. They count and pick a table's rows, not the text it is drawn as, so the
//! headings stay above what is left and a name stays a link.

use std::cmp::Ordering;
use std::future::Future;

use super::cmds;
use super::paths::{fold, tokenize, ArgKind};
use super::print::{err, note, plain, Block, Doc, Seg, Table};
use super::{unix, Cx};

/// What a line can be piped into: its name, what Tab completes, what follows it, its line in `help`.
pub(crate) const FILTERS: [(&str, ArgKind, &str, &str); 5] = [
    (
        "grep",
        ArgKind::None,
        " [-v] <words>",
        "the rows with those words: C the centers, SAS the Spurs; -v all but those",
    ),
    (
        "sort",
        ArgKind::None,
        " [-r] [column]",
        "the rows by a column, as headed or by its number; -r from the top",
    ),
    (
        "head",
        ArgKind::None,
        " [-5]",
        "the first 10 rows, or so many",
    ),
    (
        "tail",
        ArgKind::None,
        " [-5]",
        "the last 10 rows, or so many",
    ),
    ("wc", ArgKind::None, " [-l]", "how many rows"),
];

/// A line's parts between each `mark` (a `|`, a `&&`) that no quote holds, and where each starts. A
/// quote opens only while its word has nothing in it yet, as [`tokenize`] reads it.
pub(crate) fn parts<'a>(line: &'a str, mark: &str) -> Vec<(usize, &'a str)> {
    let mut out = vec![];
    let mut from = 0;
    let mut quote: Option<char> = None;
    let mut fresh = true;
    for (i, ch) in line.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => fresh = false,
            None if (ch == '"' || ch == '\'') && fresh => quote = Some(ch),
            None => {
                if i >= from && line[i..].starts_with(mark) {
                    out.push((from, &line[from..i]));
                    from = i + mark.len();
                }
                // The rest of the mark is no word either.
                fresh = ch.is_whitespace() || ch == '|' || i < from;
            }
        }
    }
    out.push((from, &line[from..]));
    out
}

/// A command and what it is piped into, in order: one, unless it pipes.
pub(crate) fn stages(line: &str) -> Vec<&str> {
    parts(line, "|")
        .into_iter()
        .map(|(_, s)| s.trim())
        .collect()
}

/// Where the command being typed starts, when the line pipes into it.
pub(crate) fn last_start(line: &str) -> Option<usize> {
    let last = parts(line, "|").pop().map(|(at, _)| at);
    last.filter(|at| *at > 0)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Filter {
    /// Rows with any of these; `not`: rows with none.
    Grep {
        any: Vec<String>,
        not: bool,
    },
    Sort {
        by: Option<String>,
        back: bool,
    },
    Head(usize),
    Tail(usize),
    Count,
}

impl Filter {
    fn name(&self) -> &'static str {
        match self {
            Filter::Grep { .. } => "grep",
            Filter::Sort { .. } => "sort",
            Filter::Head(_) => "head",
            Filter::Tail(_) => "tail",
            Filter::Count => "wc",
        }
    }

    /// One command after a `|`; Err: its name (as far as there is one), and what is wrong.
    pub(crate) fn parse(stage: &str) -> Result<Filter, (String, String)> {
        let words = tokenize(stage);
        let Some(first) = words.first() else {
            return Err(("cv".into(), "nothing after the |".into()));
        };
        let (name, args) = (fold(first), &words[1..]);
        let bad = |why: String| Err((name.clone(), why));
        match name.as_str() {
            "grep" => {
                let flag = |w: &&String| w.len() > 1 && w.starts_with('-');
                let known = |w: &str| w[1..].chars().all(|c| "vinwEF".contains(c));
                if let Some(w) = args.iter().find(|w| flag(w) && !known(w)) {
                    return bad(format!("no flag {w}: -v keeps the rows without the words"));
                }
                let not = args.iter().filter(flag).any(|w| w.contains('v'));
                let words: Vec<&str> = args
                    .iter()
                    .filter(|w| !flag(w))
                    .map(String::as_str)
                    .collect();
                // `grep "C|PF"`: any of them.
                let any: Vec<String> = words
                    .join(" ")
                    .split('|')
                    .map(|w| w.trim_end_matches('\\').trim().to_string())
                    .filter(|w| !w.is_empty())
                    .collect();
                if any.is_empty() {
                    return bad("for what? fa | grep C".into());
                }
                Ok(Filter::Grep { any, not })
            }
            "sort" => {
                let mut back = false;
                let mut by: Vec<String> = vec![];
                for w in args {
                    match w.strip_prefix('-').filter(|f| !f.is_empty()) {
                        None => by.push(w.clone()),
                        // `-rk fpts`, `-k4`: what follows the k is the column.
                        Some(flags) => {
                            let (flags, col) = flags.split_once('k').unwrap_or((flags, ""));
                            if let Some(c) = flags.chars().find(|c| !"rnfgh".contains(*c)) {
                                return bad(format!("no flag -{c}: sort -r fpts"));
                            }
                            back |= flags.contains('r');
                            if !col.is_empty() {
                                by.push(col.to_string());
                            }
                        }
                    }
                }
                let by = Some(by.join(" ")).filter(|c| !c.is_empty());
                Ok(Filter::Sort { by, back })
            }
            "head" | "tail" => {
                let mut n = 10;
                for w in args {
                    let digits = w.trim_start_matches("-n").trim_start_matches(['-', '=']);
                    if digits.is_empty() && w.starts_with('-') {
                        continue;
                    }
                    n = match digits.parse() {
                        Ok(n) => n,
                        Err(_) => return bad(format!("how many rows is \"{w}\"? {name} -5")),
                    };
                }
                Ok(if name == "head" {
                    Filter::Head(n)
                } else {
                    Filter::Tail(n)
                })
            }
            "wc" => match args.iter().find(|w| *w != "-l") {
                Some(w) => bad(format!("it counts rows (wc -l): what is {w}?")),
                None => Ok(Filter::Count),
            },
            _ => Err((
                "cv".into(),
                format!("| takes grep, sort, head, tail or wc: {first} isn't one"),
            )),
        }
    }

    fn apply(&self, doc: Doc) -> Result<Doc, String> {
        match self {
            Filter::Grep { any, not } => {
                let keep = |segs: &[&Seg]| any.iter().any(|w| has(segs, w)) != *not;
                Ok(kept(doc, keep))
            }
            Filter::Sort { by, back } => sorted(doc, by.as_deref(), *back),
            Filter::Head(n) => Ok(picked(doc, |i, _| i < *n)),
            Filter::Tail(n) => Ok(picked(doc, |i, all| i + n >= all)),
            Filter::Count => Ok(vec![Block::Line(vec![plain(rows(&doc).to_string())])]),
        }
    }
}

/// Whether a row says `word`: as typed letters anywhere in it, but a position or an NBA team
/// (`C`, `PG`, `SAS`) only as a word of its own, so `grep C` is the centers and not every Coby.
fn has(segs: &[&Seg], word: &str) -> bool {
    let short = word.len() <= 3 && word.chars().all(|c| c.is_ascii_uppercase());
    let text = segs.iter().fold(String::new(), |t, s| t + &s.text);
    if short {
        let mut words = text.split(|c: char| !c.is_alphanumeric());
        return words.any(|w| w == word);
    }
    fold(&text).contains(&fold(word))
}

fn cells(row: &[Vec<Seg>]) -> Vec<Seg> {
    let mut out = vec![];
    for c in row {
        out.extend(c.iter().cloned());
        out.push(plain("  "));
    }
    out
}

/// The lines and the rows `keep` keeps; a table left with none goes, its heading with it.
fn kept(doc: Doc, keep: impl Fn(&[&Seg]) -> bool) -> Doc {
    let line = |segs: &[Seg]| {
        segs.iter().any(|s| !s.text.trim().is_empty()) && keep(&segs.iter().collect::<Vec<_>>())
    };
    doc.into_iter()
        .filter_map(|b| match b {
            Block::Table(mut t) => {
                let keeps = |i: &usize| line(&cells(&t.rows[*i]));
                t.pick(&(0..t.rows.len()).filter(keeps).collect::<Vec<_>>());
                (!t.rows.is_empty()).then_some(Block::Table(t))
            }
            Block::Line(segs) => line(&segs).then_some(Block::Line(segs)),
            Block::Para { segs, indent } => line(&segs).then_some(Block::Para { segs, indent }),
            Block::Err(_) | Block::Draw { .. } => None,
        })
        .collect()
}

/// Rows are what a doc is counted in: its tables', or its lines where it has no table.
fn tables(doc: &Doc) -> bool {
    doc.iter()
        .any(|b| matches!(b, Block::Table(t) if !t.rows.is_empty()))
}

fn blank(segs: &[Seg]) -> bool {
    segs.iter().all(|s| s.text.trim().is_empty())
}

fn rows(doc: &Doc) -> usize {
    let tables = tables(doc);
    doc.iter()
        .map(|b| match b {
            Block::Table(t) => t.rows.len(),
            Block::Line(s) | Block::Para { segs: s, .. } if !tables && !blank(s) => 1,
            _ => 0,
        })
        .sum()
}

/// The rows `take` takes by their place among all of them. What stands around the tables goes: a
/// title above rows picked out of them says what is no longer so.
fn picked(doc: Doc, take: impl Fn(usize, usize) -> bool) -> Doc {
    let (all, tables) = (rows(&doc), tables(&doc));
    let mut at = 0;
    let mut next = || {
        at += 1;
        take(at - 1, all)
    };
    doc.into_iter()
        .filter_map(|b| match b {
            Block::Table(mut t) => {
                t.pick(&(0..t.rows.len()).filter(|_| next()).collect::<Vec<_>>());
                (!t.rows.is_empty()).then_some(Block::Table(t))
            }
            Block::Line(s) if !tables && !blank(&s) => next().then_some(Block::Line(s)),
            Block::Para { segs, indent } if !tables && !blank(&segs) => {
                next().then_some(Block::Para { segs, indent })
            }
            _ => None,
        })
        .collect()
}

/// A cell as it sorts: a number wherever it starts with one ("41.5", "+3.2", "2 left").
#[derive(Debug, PartialEq)]
enum Key {
    Num(f64),
    Text(String),
    Nothing,
}

fn key(cell: Option<&Vec<Seg>>) -> Key {
    let text = cell.map_or(String::new(), |c| {
        c.iter().map(|s| s.text.as_str()).collect::<String>()
    });
    let text = text.trim();
    if matches!(text, "" | "·" | "—" | "(open)") {
        return Key::Nothing;
    }
    let first = text.split_whitespace().next().unwrap_or("");
    let number = first.replace(',', "").replace('−', "-");
    let number = number.trim_start_matches('+').trim_end_matches('%');
    match number.parse::<f64>() {
        Ok(n) if n.is_finite() => Key::Num(n),
        _ => Key::Text(fold(text)),
    }
}

/// Each table with that column by it, lowest first (`back`: highest), rows with nothing there last.
fn sorted(mut doc: Doc, by: Option<&str>, back: bool) -> Result<Doc, String> {
    let column = |t: &Table| match by {
        None => Some(0),
        Some(c) => column(t, c),
    };
    let mut heads: Vec<String> = vec![];
    let mut found = false;
    for b in &mut doc {
        let Block::Table(t) = b else { continue };
        let Some(i) = column(t) else {
            heads.extend(t.head.iter().flatten().filter(|h| !h.is_empty()).cloned());
            continue;
        };
        found = true;
        // What it is sorted by stays on the screen: only a layout with that heading may stand in.
        let head = t.head.as_ref().and_then(|h| h.get(i));
        let head = head.cloned().unwrap_or_default();
        let has = |n: &Table| n.head.iter().flatten().any(|h| *h == head);
        t.narrower.retain(|n| !head.is_empty() && has(n));
        let mut order: Vec<usize> = (0..t.rows.len()).collect();
        order.sort_by(|a, b| {
            let (a, b) = (key(t.rows[*a].get(i)), key(t.rows[*b].get(i)));
            let order = match (&a, &b) {
                (Key::Nothing, Key::Nothing) => return Ordering::Equal,
                (Key::Nothing, _) => return Ordering::Greater,
                (_, Key::Nothing) => return Ordering::Less,
                (Key::Num(a), Key::Num(b)) => a.total_cmp(b),
                (Key::Text(a), Key::Text(b)) => a.cmp(b),
                (Key::Num(_), Key::Text(_)) => Ordering::Less,
                (Key::Text(_), Key::Num(_)) => Ordering::Greater,
            };
            if back {
                order.reverse()
            } else {
                order
            }
        });
        t.pick(&order);
    }
    match by {
        Some(c) if !found && heads.is_empty() => Err(format!("no table here to sort by {c}")),
        Some(c) if !found => Err(format!("no column {c}: {}", heads.join(", "))),
        _ => Ok(doc),
    }
}

/// The column a word names: by its heading (or the start of it), or by its number from 1.
fn column(t: &Table, name: &str) -> Option<usize> {
    let widest = t.rows.iter().map(Vec::len).max().unwrap_or(0);
    if let Ok(n) = name.parse::<usize>() {
        return n.checked_sub(1).filter(|i| *i < widest);
    }
    let q = fold(name);
    let heads: Vec<String> = t.head.iter().flatten().map(|h| fold(h)).collect();
    let whole = heads.iter().position(|h| *h == q);
    whole.or_else(|| heads.iter().position(|h| h.starts_with(&q)))
}

/// What a pipe that left nothing says.
const NO_ROW: &str = "no row has that";

/// What `grep`s leave of some lines, taken as they come: nothing they do waits for the end.
pub(crate) fn through(greps: &[Filter], doc: Doc) -> Doc {
    let grep = |doc: Doc, f: &Filter| f.apply(doc).unwrap_or_default();
    greps.iter().fold(doc, grep)
}

/// Runs a command that pipes.
pub(crate) async fn run(cx: Cx, first: String, filters: Vec<Filter>) {
    let words = tokenize(&first);
    if let Some(name) = unix::sends(&words) {
        let why = format!("{name} asks before it sends: run it without the |");
        return cx.print(vec![err(&name, why)]);
    }
    // Plays go on as long as the game does, and a grep needs no end: it takes each as it happens.
    let greps = filters.iter().all(|f| matches!(f, Filter::Grep { .. }));
    let own = unix::meant(&words).unwrap_or(words);
    if greps && own.first().is_some_and(|w| fold(w) == "plays") {
        let sifting = cx.sifting(filters);
        cmds::run_line(sifting.clone(), first).await;
        if !sifting.told() {
            cx.fail();
            // Into another program, nothing is nothing.
            cx.print((!cx.batch()).then(|| note(NO_ROW)).into_iter().collect());
        }
        return;
    }
    into(cx, filters, |cx| cmds::run_line(cx, first)).await;
}

/// Runs a command with what it prints kept, and prints what the filters make of that.
pub(crate) async fn into<F>(cx: Cx, filters: Vec<Filter>, command: impl FnOnce(Cx) -> F)
where
    F: Future<Output = ()>,
{
    let caught = cx.catching(false, true);
    cx.wait("reading…");
    command(caught.clone()).await;
    cx.live(vec![]);
    let mut doc = caught.caught();
    // What went wrong is on the screen already, and there is nothing to work on. One that worked and
    // printed nothing (`cd`) is no row: a `grep` finds none in it, and `wc` counts them.
    if doc.is_empty() && cx.st(|s| s.code != 0 || s.interrupted) {
        return;
    }
    for f in &filters {
        doc = match f.apply(doc) {
            Ok(d) => d,
            Err(why) => return cx.print(vec![err(f.name(), why)]),
        };
    }
    if doc.is_empty() {
        cx.fail();
        // Into another program, nothing is nothing.
        doc.extend((!cx.batch()).then(|| note(NO_ROW)));
    }
    cx.print(fitted(cx.st(|s| s.cols), doc));
}

/// What a line prints, its pipes worked and its errors in it: what `watch` shows.
pub(crate) async fn output(cx: &Cx, line: &str) -> Doc {
    let stages = stages(line);
    let caught = cx.catching(true, stages.len() > 1);
    cmds::run_line(caught.clone(), stages[0].to_string()).await;
    let mut doc = caught.caught();
    let failed = |doc: &Doc| doc.iter().any(|b| matches!(b, Block::Err(_)));
    for s in &stages[1..] {
        if failed(&doc) {
            break;
        }
        doc = match Filter::parse(s) {
            Ok(f) => match f.apply(doc) {
                Ok(d) => d,
                Err(why) => vec![err(f.name(), why)],
            },
            Err((name, why)) => vec![err(&name, why)],
        };
    }
    if doc.is_empty() && stages.len() > 1 && !cx.batch() {
        doc.push(note(NO_ROW));
    }
    fitted(cx.st(|s| s.cols), doc)
}

/// What the pipes left, each table in the layout that fits the screen.
fn fitted(cols: u16, doc: Doc) -> Doc {
    doc.into_iter()
        .map(|b| match b {
            Block::Table(t) => Block::Table(t.fitted(cols)),
            b => b,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Doc {
        let row = |who: &str, pos: &str, pts: &str| {
            vec![vec![plain(who)], vec![plain(pos)], vec![plain(pts)]]
        };
        vec![
            Block::Line(vec![plain("4 free agents")]),
            Block::Table(
                Table::headed(&["PLAYER", "POS", ">FPTS"])
                    .row(row("Coby White", "PG", "+3.5"))
                    .row(row("Walker Kessler", "C", "12.0"))
                    .row(row("Tristan Vukcevic", "F-C · WAS", "·"))
                    .row(row("Alperen Şengün", "C", "1,040")),
            ),
            note("add coby white picks him up"),
        ]
    }

    fn text(doc: &Doc) -> Vec<String> {
        let of = |s: &[Seg]| s.iter().map(|s| s.text.as_str()).collect::<String>();
        doc.iter()
            .flat_map(|b| match b {
                Block::Table(t) => t.rows.iter().map(|r| of(&r[0])).collect(),
                Block::Line(s) => vec![of(s)],
                _ => vec![],
            })
            .collect()
    }

    fn through(line: &str) -> Vec<String> {
        let mut d = doc();
        for s in stages(line) {
            d = Filter::parse(s).unwrap().apply(d).unwrap();
        }
        text(&d)
    }

    #[test]
    fn a_line_is_cut_at_its_pipes() {
        assert_eq!(
            stages("fa thu | grep C |head -5"),
            ["fa thu", "grep C", "head -5"]
        );
        assert_eq!(stages("dime \"a | b\" | wc"), ["dime \"a | b\"", "wc"]);
        // A quote inside a word is a letter, as the shell reads it.
        assert_eq!(stages("stats De'Aaron | wc"), ["stats De'Aaron", "wc"]);
        assert_eq!(stages("ls"), ["ls"]);
        assert_eq!(last_start("fa | gr"), Some(4));
        assert_eq!(last_start("fa"), None);
    }

    #[test]
    fn grep_keeps_the_rows_that_say_it() {
        // A position is a word of its own; letters are found anywhere, accents or not.
        assert_eq!(
            through("grep C"),
            ["Walker Kessler", "Tristan Vukcevic", "Alperen Şengün"]
        );
        assert_eq!(through("grep WAS"), ["Tristan Vukcevic"]);
        assert_eq!(through("grep sengun"), ["Alperen Şengün"]);
        assert_eq!(
            through("grep \"PG|kess\""),
            ["Coby White", "Walker Kessler"]
        );
        assert_eq!(
            through("grep coby white"),
            ["Coby White", "  add coby white picks him up"]
        );
        assert_eq!(
            through("grep -v C | head"),
            ["Coby White"],
            "what stands around a table is no row"
        );
        assert!(through("grep nobody").is_empty());
    }

    #[test]
    fn sort_reads_a_column_s_numbers() {
        assert_eq!(
            through("sort -r fpts | head -3"),
            ["Alperen Şengün", "Walker Kessler", "Coby White"]
        );
        assert_eq!(
            through("sort -k3 | tail -n 2"),
            ["Alperen Şengün", "Tristan Vukcevic"],
            "a blank is last either way"
        );
        assert_eq!(through("sort -rk FP | head -1"), ["Alperen Şengün"]);
        assert_eq!(through("sort | head -n1"), ["Alperen Şengün"]);
        let sort = Filter::parse("sort points").unwrap();
        assert_eq!(
            sort.apply(doc()).err().unwrap(),
            "no column points: PLAYER, POS, FPTS"
        );
    }

    #[test]
    fn wc_counts_rows() {
        assert_eq!(through("wc -l"), ["4"]);
        assert_eq!(through("grep C | wc"), ["3"]);
        let lines = vec![note("one"), Block::Line(vec![]), note("two")];
        assert_eq!(rows(&lines), 2);
        assert_eq!(text(&picked(lines, |i, _| i < 1)), ["  one"]);
    }

    #[test]
    fn what_a_pipe_cannot_take_is_said() {
        let why = |s: &str| Filter::parse(s).unwrap_err().1;
        assert_eq!(why(""), "nothing after the |");
        assert!(why("awk 1").contains("awk isn't one"));
        assert!(why("grep").contains("for what?"));
        assert!(why("grep -z a").contains("no flag -z"));
        assert!(why("sort -q").contains("no flag -q"));
        assert!(why("head x").contains("how many rows"));
        assert!(why("wc -w").contains("counts rows"));
    }
}
