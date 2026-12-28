//! `view`: everything that takes the whole screen. A player's season (`view wembanyama`), one of a
//! night's games, live (`view spurs`, `view sas@dal`, `view game`): the box scores, the plays, the
//! margin (`game_view.rs`), or your whole matchup, live (`view matchup`, `view .`): both lineups, the
//! plays of all their games, the week (`matchup_view.rs`). What reads inline is a command of its own
//! (`stats`, `plays`, `games`, `matchup`).
//!
//! The last two are read for here: the command asks for what the view wants, hands it each answer,
//! and holds one stream of the live wire while the night has a game to come or on: the night's sheet
//! and every game's plays.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Value};

use super::cmds::{lineup_at, name_player, read_stats, read_team};
use super::data::NightRead;
use super::full::{Call, Reads};
use super::game_view::GameView;
use super::matchup_view::{MatchupView, Opened};
use super::paths::{
    all_players, fold, tab_players, word_completion, ArgKind, Candidate, CompleteIn, Completion,
    ShellPlayer, ShellTeam, Where, PICK_MAX,
};
use super::plays::{
    self, day_text, game_for, night, pair_of, result, team_of, Game, Look, Night, People, Person,
    Side,
};
use super::print::{bold, dim, err, mid, plain, Block, Doc, Table};
use super::team::{day_of, finish_line, my_team, para, score_line};
use super::Cx;
use crate::data::ViewInput;

/// The one view that is about a team of yours: a day of the week follows it, not a name.
const MATCHUP: &str = "matchup";

/// The words that ask for a player's season, whatever else his name is.
const PLAYER: [&str; 2] = ["player", "season"];

/// The words that say which kind of view is meant, for a name that could be either.
const KINDS: [(&str, &str); 3] = [
    (MATCHUP, "your whole matchup, live, with every game's plays"),
    ("game", "a game: tonight's, or a team's or player's, live"),
    ("player", "a player's season"),
];

/// The nights Tab offers after a game's name; any date does.
const NIGHTS: [(&str, &str); 2] = [
    ("yesterday", "the night before"),
    ("tomorrow", "the next night"),
];

// ---------------------------------------------------------------------------
// What was asked
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum Asked {
    /// A player's season, by his name.
    Player(String),
    /// A game: whose (nobody's: the night's), and the night.
    Game { name: String, day: Option<String> },
    /// The matchup of the team the prompt is in, on a day of its week (None: the prompt's, or today).
    Matchup(Option<String>),
    /// The matchup of the team, or its day, a path names: `.`, `~/paint-beasts/thu`.
    At(String),
    /// Nothing: what there is to view.
    Nothing,
}

/// Whether a word names a night rather than a team or a player: the words the server reads.
fn is_day(word: &str) -> bool {
    const NEAR: [&str; 5] = ["tonight", "today", "yesterday", "tomorrow", "tmrw"];
    const WEEK: [&str; 7] = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    let w = fold(word);
    let dated = w.starts_with(|c: char| c.is_ascii_digit())
        && w.contains(['/', '-'])
        && w.chars()
            .all(|c| c.is_ascii_digit() || c == '/' || c == '-');
    dated || NEAR.contains(&w.as_str()) || (w.len() >= 3 && WEEK.iter().any(|d| d.starts_with(&w)))
}

fn asked(args: &[String]) -> Asked {
    let first = args.first().map(|w| fold(w)).unwrap_or_default();
    let (kind, rest) = match first.as_str() {
        "" => return Asked::Nothing,
        "game" | "games" => (Some("game"), &args[1..]),
        w if PLAYER.contains(&w) => (Some("player"), &args[1..]),
        MATCHUP => {
            let day = args[1..].join(" ");
            return Asked::Matchup((!day.is_empty()).then_some(day));
        }
        _ => (None, args),
    };
    if kind == Some("player") {
        return Asked::Player(rest.join(" "));
    }
    let (day, name) = match rest.split_last() {
        Some((last, name)) if is_day(last) => (Some(fold(last)), name.join(" ")),
        _ => (None, rest.join(" ")),
    };
    // A team's name is its game; anyone else's his season, unless a night comes after it.
    let game =
        kind.is_some() || day.is_some() || team_of(&name).is_some() || pair_of(&name).is_some();
    if game {
        Asked::Game { name, day }
    } else if name.starts_with(['.', '~', '/']) || name.contains('/') {
        Asked::At(name)
    } else {
        Asked::Player(name)
    }
}

pub(crate) async fn run(cx: &Cx, args: &[String]) {
    let mut asked = asked(args);
    // One of your teams by its own name is its matchup, unless a player was asked for.
    let kind = args
        .first()
        .is_some_and(|w| PLAYER.contains(&fold(w).as_str()));
    if let (Asked::Player(name), false) = (&asked, kind) {
        let mine = |t: &ShellTeam| fold(&t.name) == fold(name) || t.slug == fold(name);
        let teams = cx.st(|s| s.teams.clone()).unwrap_or_default();
        if let Some(t) = teams.into_iter().find(mine) {
            asked = Asked::At(format!("~/{}", t.slug));
        }
    }
    if cx.batch() && asked != Asked::Nothing {
        let instead = match &asked {
            Asked::Game { name, .. } if name.is_empty() => "games prints the night".to_string(),
            Asked::Game { name, .. } => format!("plays {name} prints the game"),
            Asked::Player(q) => format!("stats {q} prints him"),
            Asked::Matchup(day) => {
                let day = day.as_ref().map(|d| format!(" {d}")).unwrap_or_default();
                format!("matchup{day} prints it")
            }
            Asked::At(_) => "in the team's folder, matchup prints it".into(),
            Asked::Nothing => unreachable!("it draws nothing"),
        };
        return cx.print(vec![err(
            "view",
            format!("it draws on a whole screen, and there is none here: {instead}"),
        )]);
    }
    match asked {
        Asked::Nothing => cx.print(help_doc()),
        Asked::Player(q) => player(cx, &q).await,
        Asked::Game { name, day } => game(cx, &name, day.as_deref()).await,
        Asked::Matchup(day) => {
            if let Some(team) = my_team(cx, "view") {
                if let Ok(day) = day_of(cx, "view", &team, day.as_deref()).await {
                    whole(cx, &team, day.map(|d| d.key)).await;
                }
            }
        }
        Asked::At(path) => match lineup_at(cx, &path).await {
            Ok((team, day)) => whole(cx, &team, day).await,
            Err(why) => cx.print(vec![err("view", why)]),
        },
    }
}

/// `help view`, and `view` alone.
pub(crate) fn help_doc() -> Doc {
    let mut t = Table::plain();
    for (line, about) in [
        ("view wembanyama", "his season: chart, sparklines, games"),
        (
            "view spurs, view sas@dal",
            "their game, live: box scores, plays, margin · tonight's, else the latest",
        ),
        (
            "view game",
            "tonight's games, one at a time: in a team's folder the one with most of your matchup",
        ),
        ("view game wembanyama", "the game he plays in"),
        ("view spurs 12/20", "a night by its date, or yesterday, tue"),
        (
            "view matchup",
            "your whole matchup, live: both lineups, the plays of every game they are in, the week",
        ),
        (
            "view matchup thu",
            "a day of it · view . and view paint-beasts are a team's too",
        ),
        (
            "view player washington",
            "a player whose name is also a team's",
        ),
    ] {
        t = t.row(vec![vec![mid(line)], vec![dim(about)]]);
    }
    vec![Block::Table(t)]
}

// ---------------------------------------------------------------------------
// A player's season
// ---------------------------------------------------------------------------

async fn player(cx: &Cx, q: &str) {
    let Some(p) = name_player(cx, "view", q).await else {
        return;
    };
    let Some(stats) = read_stats(cx, &p).await else {
        return;
    };
    let pos = p.pos.clone();
    cx.view(ViewInput { stats, pos }, &p.name).await;
    cx.print(vec![Block::Line(vec![
        plain("  "),
        cx.name(&super::data::Who::from(&p), Default::default()),
        dim(" · his season, drawn with ratatui"),
    ])]);
}

// ---------------------------------------------------------------------------
// Your matchup
// ---------------------------------------------------------------------------

/// A team's matchup on the whole screen, opened on a day of its week (by its folder; None: today).
async fn whole(cx: &Cx, team: &ShellTeam, day: Option<String>) {
    let Some(week) = read_team(cx, team, "view").await else {
        return;
    };
    let fail = |why: String| cx.land(vec![err("view", why)]);
    let index = match &day {
        None => None,
        Some(key) => match week.days.iter().find(|d| d.key == *key) {
            Some(d) => Some(d.index),
            None => return fail(format!("{} has no day {key} this week", team.slug)),
        },
    };
    if week.days.is_empty() {
        return fail(format!("{} has no matchup this week", team.name));
    }
    cx.wait("reading tonight's games…");
    let tonight = match night(cx, None).await {
        Ok(night) => night,
        Err(why) => return fail(why),
    };
    let view = MatchupView::new(Opened {
        team: team.id,
        week,
        tonight,
        day: index,
        demo: cx.st(|s| s.demo),
        look: Look::now(cx),
    });
    let (title, follow) = (view.title(), view.follows());
    let view = Rc::new(RefCell::new(view));
    hold(cx, &view, &title, follow).await;
    let view = view.borrow();
    cx.land(match view.last() {
        Some(m) => vec![para(score_line(m)), para(finish_line(m))],
        None => vec![],
    });
}

// ---------------------------------------------------------------------------
// A game
// ---------------------------------------------------------------------------

/// The night a word names, by its date: a day of the team's week, else as the server reads it.
async fn dated(cx: &Cx, word: &str) -> Result<String, String> {
    let when = match cx.cwd_team() {
        Some(t) => super::team::night(cx, &t, "view", Some(word))
            .await
            .map_err(|()| String::new())?,
        None => Some(word.to_string()),
    };
    let args = json!({ "teamId": null, "what": "games", "query": { "when": when } });
    let read = cx.get::<NightRead>("terminal", args).await;
    let date = read.map_err(|f| f.message)?.date;
    (!date.is_empty())
        .then_some(date)
        .ok_or_else(|| format!("no night named {word}"))
}

/// Your matchup's players, where the prompt is in a team: they stand out.
async fn matchup(cx: &Cx) -> Option<(People, Vec<ShellPlayer>)> {
    let team = cx.cwd_team()?;
    let week = read_team(cx, &team, "view").await?;
    let mut people = People::new();
    for p in &week.players {
        let side = match p.place() {
            Where::Roster => Side::Yours,
            Where::Opp => Side::Theirs,
            Where::Fa | Where::Nba => continue,
        };
        if let Some(id) = p.nba_id {
            let name = p.name.clone();
            people.entry(id).or_insert(Person { name, side });
        }
    }
    Some((people, week.players.clone()))
}

/// The game to open of a night nobody was named for: one that is on before one to tip before one
/// that is over, and of those the one with most of your matchup's players, then the closest.
fn first_of(night: &Night, players: &[ShellPlayer]) -> usize {
    let mut in_team: HashMap<&str, i64> = HashMap::new();
    for p in players.iter().filter(|p| p.place() != Where::Fa) {
        *in_team.entry(p.team.as_deref().unwrap_or("")).or_default() += 1;
    }
    let of = |g: &Game| {
        let men = |t: &str| in_team.get(t).copied().unwrap_or(0);
        let stage = match g.status.as_str() {
            "in_progress" => 0,
            "scheduled" => 1,
            _ => 2,
        };
        let apart = (g.away_score.unwrap_or(0) - g.home_score.unwrap_or(0)).abs();
        (stage, -(men(&g.away_team) + men(&g.home_team)), apart)
    };
    let best = night.games.iter().enumerate().min_by_key(|(_, g)| of(g));
    best.map_or(0, |(i, _)| i)
}

/// What was asked for.
struct Found {
    night: Night,
    /// Its place in the night.
    at: usize,
    /// It is tonight, and not every game is over: the night is followed.
    going: bool,
    /// The player named, if one was: his team, his id and his name.
    him: Option<(String, i64, String)>,
}

/// The night, and which of its games was asked for.
async fn find(
    cx: &Cx,
    name: &str,
    day: Option<&str>,
    players: &[ShellPlayer],
) -> Result<Found, String> {
    let mut him = None;
    let pair = if name.is_empty() {
        None
    } else if let Some(t) = team_of(name) {
        Some((t, None))
    } else if let Some((a, b)) = pair_of(name) {
        Some((a, Some(b)))
    } else {
        // Why he isn't found is printed by the search itself.
        let p = name_player(cx, "view", name).await.ok_or(String::new())?;
        let team = p.team.as_deref().and_then(team_of);
        let team = team.ok_or_else(|| format!("{} is on no NBA team", p.name))?;
        him = p.nba_id.map(|id| (team.code.to_string(), id, p.name));
        Some((team, None))
    };
    let tonight = night(cx, None).await?;
    let date = match (day, pair) {
        (Some(word), _) => Some(dated(cx, word).await?),
        (None, None) => None,
        // Tonight's, else the last they played.
        (None, Some((team, against))) => {
            Some(game_for(cx, &tonight, team, against).await?.0.game_date)
        }
    }
    .filter(|d| !d.is_empty() && *d != tonight.date);
    // Only tonight's is followed: a night to come has nothing to say yet, and a game put off stays
    // to tip for good.
    let going = date.is_none() && tonight.games.iter().any(|g| g.status != "final");
    let when = || match &date {
        Some(d) => format!("on {}", day_text(d)),
        None => "tonight".into(),
    };
    let all = match &date {
        Some(d) => night(cx, Some(d)).await?,
        None => tonight,
    };
    if all.games.is_empty() {
        let hint = if day.is_none() {
            " · view game yesterday opens the last night's"
        } else {
            ""
        };
        return Err(format!("no games {}{hint}", when()));
    }
    let at = match pair {
        None => first_of(&all, players),
        Some((team, against)) => {
            let fits = |g: &Game| g.has(team.code) && against.is_none_or(|o| g.has(o.code));
            all.games
                .iter()
                .position(fits)
                .ok_or_else(|| match against {
                    Some(o) => {
                        format!("the {} and the {} don't meet {}", team.nick, o.nick, when())
                    }
                    None => format!("the {} don't play {}", team.nick, when()),
                })?
        }
    };
    Ok(Found {
        night: all,
        at,
        going,
        him,
    })
}

async fn game(cx: &Cx, name: &str, day: Option<&str>) {
    let fail = |why: String| {
        // A failure already told is not told again.
        cx.land(if why.is_empty() {
            vec![]
        } else {
            vec![err("view", why)]
        })
    };
    let in_team = cx.cwd_team().is_some();
    let (mut people, players) = match matchup(cx).await {
        Some(m) => m,
        None if in_team => return,
        None => Default::default(),
    };
    cx.wait("finding the game…");
    let Found {
        night: all,
        at,
        going,
        him,
    } = match find(cx, name, day, &players).await {
        Ok(found) => found,
        Err(why) => return fail(why),
    };
    if let Some((_, id, name)) = &him {
        let name = name.clone();
        let side = Side::Asked;
        people.entry(*id).or_insert(Person { name, side });
    }
    let ids: Vec<String> = all.games.iter().filter_map(|g| g.game_id.clone()).collect();
    let mut view = GameView::new(all, at, going, people, Look::now(cx));
    if let Some((team, id, name)) = &him {
        view.point(team, *id, name);
    }
    show(cx, view, going.then_some(ids)).await;
}

/// A game's view on the screen until it is closed, and how the game stood then.
async fn show(cx: &Cx, view: GameView, follow: Option<Vec<String>>) {
    let title = view.title();
    let view = Rc::new(RefCell::new(view));
    hold(cx, &view, &title, follow).await;
    let view = view.borrow();
    let g = view.game();
    let mut line = vec![plain("  ")];
    if g.status == "final" || g.status == "in_progress" {
        line.extend(result(
            g,
            g.away_score.unwrap_or(0),
            g.home_score.unwrap_or(0),
        ));
    } else {
        line.push(bold(view.title()));
    }
    line.push(dim(format!(
        " · {} · {}",
        view.status(),
        day_text(&g.game_date)
    )));
    cx.print(vec![Block::Line(line)]);
}

/// Holds a view on the screen until it is closed: it is handed what it asks for and, while the games
/// to `follow` are on or to come, what is pushed of them.
async fn hold<V: Reads + 'static>(
    cx: &Cx,
    view: &Rc<RefCell<V>>,
    title: &str,
    follow: Option<Vec<String>>,
) {
    let stream = cx.stream();
    cx.show(view.clone(), title, Some(stream));
    ask(cx, view, stream);
    let held = follow.is_some();
    if let Some(ids) = follow {
        cx.call_into(
            stream,
            "plays",
            json!({ "games": ids, "sheet": true, "stream": stream }),
            |a| match a {
                Ok(_) => json!({ "event": "_ended" }),
                Err(f) => json!({ "event": "_ended", "message": f.message }),
            },
        );
    }
    let closed = {
        let cx = cx.clone();
        Box::pin(async move {
            cx.closed().await;
            Ok(Value::Null)
        })
    };
    let _ = cx
        .read_stream(stream, closed, |e| {
            view.borrow_mut().event(&e);
            ask(cx, view, stream);
            cx.redraw();
        })
        .await;
    if held {
        cx.tell("plays_stop", json!({ "stream": stream }));
    }
}

/// Asks for everything the view wants, each answer an event of its stream: `data`, or `message` when
/// there is none, with what was asked.
fn ask<V: Reads>(cx: &Cx, view: &Rc<RefCell<V>>, stream: u32) {
    let calls = view.borrow_mut().calls();
    for Call { kind, args, to } in calls {
        let Some(mut to) = to else {
            cx.tell(kind, args);
            continue;
        };
        cx.call_into(stream, kind, args, move |a| {
            match a {
                Ok(data) => to["data"] = data,
                Err(f) => to["message"] = json!(f.message),
            }
            to
        });
    }
}

// ---------------------------------------------------------------------------
// Tab
// ---------------------------------------------------------------------------

/// The kind that starts what is typed after `view`, once a space follows it.
fn kind_typed(typed: &str) -> Option<&'static str> {
    let k = fold(typed.split_once(' ')?.0);
    KINDS.iter().find(|(n, _)| *n == k).map(|(n, _)| *n)
}

/// Where what comes after the kind of view starts, if a kind is there.
fn after_kind(line: &str, arg: usize) -> usize {
    let typed = &line[arg..];
    match kind_typed(typed) {
        Some(k) => arg + typed.len() - typed[k.len()..].trim_start().len(),
        None => arg,
    }
}

/// Where the name after `view` starts: None where a day goes instead.
pub(super) fn name_start(line: &str, arg: usize) -> Option<usize> {
    let named = kind_typed(&line[arg..]) != Some(MATCHUP);
    named.then(|| after_kind(line, arg))
}

/// What Tab offers after `view`: the kinds, the players its week names, the NBA's teams and yours;
/// after `view player` every player of the week alone, after `view matchup` a day of it, and after a
/// game's name another night.
/// `arg` is where the words after the command start, `word` the one at the caret.
pub(super) fn complete(c: &CompleteIn, arg: usize, word: usize) -> Option<Completion> {
    let listed = |start: usize, candidates: Vec<Candidate>| {
        (!candidates.is_empty()).then_some(Completion { start, candidates })
    };
    let offer = |list: &[(&str, &str)], typed: &str| -> Vec<Candidate> {
        let begins = |(w, _): &&(&str, &str)| w.starts_with(typed) && *w != typed;
        let of = |(w, about): &(&str, &str)| Candidate {
            value: format!("{w} "),
            label: (*w).into(),
            note: Some((*about).into()),
        };
        list.iter().filter(begins).map(of).collect()
    };
    let kind = kind_typed(&c.line[arg..]);
    let from = after_kind(c.line, arg);
    if kind == Some(MATCHUP) {
        let day = ArgKind::Words {
            days: true,
            words: &[],
            flags: &[],
        };
        return word_completion(c, day, from, word.max(from));
    }
    let q = fold(c.line[from..].trim_start_matches(['"', '\'']));
    if kind == Some("player") {
        let hits = if q.trim().is_empty() {
            all_players(c.players)
        } else {
            tab_players(c.players, &q)
        };
        return listed(
            from,
            hits.into_iter().map(plays::player).take(PICK_MAX).collect(),
        );
    }
    // A name that stands on its own, or `game` alone, is followed by a night.
    let word = word.max(from);
    let before = c.line[from..word].trim().trim_matches(['"', '\'']);
    let whole = |p: &ShellPlayer| fold(&p.name) == fold(before);
    if team_of(before).is_some() || pair_of(before).is_some() || c.players.iter().any(whole) {
        return listed(word, offer(&NIGHTS, &fold(&c.line[word..])));
    }
    let (players, teams) = plays::names(c, &q);
    let kinds = if kind.is_none() {
        offer(&KINDS, &q)
    } else {
        vec![]
    };
    let nights = if kind.is_some() && !q.is_empty() {
        offer(&NIGHTS, &q)
    } else {
        vec![]
    };
    // With nothing typed, your matchup's players come before the league's teams; a word typed is a
    // team's before it is letters inside a name.
    let first = kinds.into_iter().chain(nights);
    let yours = c
        .world
        .teams
        .iter()
        .filter(|t| kind.is_none() && t.slug.starts_with(&q));
    let yours = yours.map(|t| Candidate {
        value: format!("{} ", t.slug),
        label: t.slug.clone(),
        note: Some(format!("{}'s matchup, live", t.name)),
    });
    let all: Vec<Candidate> = if q.is_empty() {
        first.chain(players).chain(teams).take(PICK_MAX).collect()
    } else {
        let teams = teams.into_iter().chain(yours);
        first.chain(teams).chain(players).take(PICK_MAX).collect()
    };
    listed(from, all)
}

#[cfg(test)]
mod tests {
    use super::super::matchup_view::tests as matchup_view;
    use super::super::plays::tests::{
        board, change, dunk, game, push, stream, term, term_in, up, FLAGG, GAME, WEMBY,
    };
    use super::super::testing::Term;
    use super::super::Failure;
    use super::*;

    const EARLY: &str = "0022600399";
    const LATE: &str = "0022600401";

    fn line(id: i64, name: &str, team: &str, pts: i64) -> Value {
        json!({ "player_id": id, "player_name": name, "team": team, "min": 28, "pts": pts, "fpts": pts * 2 })
    }

    /// Tonight: one over, one on, one to tip.
    fn tonight() -> Term {
        let mut to_tip = game(LATE, "LAL", "PHX", "scheduled");
        to_tip["away_score"] = Value::Null;
        to_tip["home_score"] = Value::Null;
        let mut on = game(GAME, "SAS", "DAL", "in_progress");
        on["period"] = json!(3);
        on["game_clock"] = json!("PT07M23.00S");
        let t = term(
            json!([game(EARLY, "CHI", "BOS", "final"), on.clone(), to_tip]),
            vec![dunk(1), board(2)],
        );
        t.host.answer("game_detail", move |a| {
            let mut on = on.clone();
            on["game_id"] = a["gameId"].clone();
            Ok(json!({
                "game": on, "home_periods": [25, 30, 16, 0], "away_periods": [30, 28, 20, 0],
                "score_history": [], "lines_source": "live",
                "lines": [line(WEMBY, "Victor Wembanyama", "SAS", 24), line(FLAGG, "Cooper Flagg", "DAL", 22)],
            }))
        });
        t.host.answer("stats", |_| {
            Ok(json!({ "id": WEMBY, "name": "Victor Wembanyama", "team": "SAS", "games_played": 0 }))
        });
        t
    }

    fn shown(t: &Term, text: &str) {
        let s = t.screen().join("\n");
        assert!(s.contains(text), "{text:?} in\n{s}");
    }

    #[test]
    fn a_name_says_which_view() {
        let ask = |line: &str| asked(&super::super::paths::tokenize(line));
        let of = |name: &str, day: Option<&str>| Asked::Game {
            name: name.into(),
            day: day.map(str::to_string),
        };
        let him = |name: &str| Asked::Player(name.into());
        assert_eq!(ask(""), Asked::Nothing);
        assert_eq!(ask("wembanyama"), him("wembanyama"));
        assert_eq!(ask("victor wembanyama"), him("victor wembanyama"));
        assert_eq!(ask("spurs"), of("spurs", None));
        assert_eq!(ask("sas@dal"), of("sas@dal", None));
        assert_eq!(ask("spurs at mavs tue"), of("spurs at mavs", Some("tue")));
        assert_eq!(ask("game"), of("", None));
        assert_eq!(ask("game Yesterday"), of("", Some("yesterday")));
        assert_eq!(ask("game wembanyama"), of("wembanyama", None));
        // A night only a game has; a name that is both says which with a word before it.
        assert_eq!(ask("wembanyama 12/20"), of("wembanyama", Some("12/20")));
        assert_eq!(ask("washington"), of("washington", None));
        assert_eq!(ask("player washington"), him("washington"));
        for (word, day) in [
            ("mon", true),
            ("sund", true),
            ("2026-12-20", true),
            ("tomorrow", true),
            ("76ers", false),
            ("mo", false),
            ("green", false),
        ] {
            assert_eq!(is_day(word), day, "{word}");
        }
    }

    #[test]
    fn opens_the_game_that_is_on_and_follows_it() {
        let mut t = tonight();
        t.run("view game");
        assert!(t.vt.screen().alternate_screen());
        assert_eq!(t.host.calls_of("mode"), [json!({ "view": "SAS at DAL" })]);
        assert_eq!(
            t.host.calls_of("game_detail"),
            [json!({ "date": "2026-12-22", "gameId": GAME })]
        );
        // One stream: the night's sheet, and every game's plays.
        let s = stream(&t);
        assert_eq!(
            t.host.calls_of("plays"),
            [json!({ "games": [EARLY, GAME, LATE], "sheet": true, "stream": s })]
        );
        shown(&t, "V. Wembanyama");
        shown(&t, "Q3 7:23");
        shown(&t, "makes alley-oop dunk");

        up(&mut t);
        let hot = json!({ "event": "lines", "data": { "game_date": "2026-12-22",
            "games": [{ "game_id": GAME, "period": 3, "game_clock": "PT06M50.00S", "away_score": 81,
                        "home_score": 71, "game_status": 2 }],
            "lines": [{ "player_id": WEMBY, "player_name": "Victor Wembanyama", "game_id": GAME,
                        "min": 29, "pts": 27, "fpts": 57 }] }});
        push(&mut t, hot);
        shown(&t, "SAS 81");
        shown(&t, "Q3 6:50");
        push(&mut t, change(41, &[board(3)], &[], false));
        shown(&t, "● live");

        // It leaves how the game stands, and lets go of the stream.
        t.keys("q");
        assert!(!t.vt.screen().alternate_screen());
        assert_eq!(t.host.calls_of("plays_stop"), [json!({ "stream": s })]);
        assert_eq!(
            t.host.calls_of("mode").last(),
            Some(&json!({ "view": null }))
        );
        let all = t.all();
        assert!(all.contains("  SAS 81 DAL 71 · Q3 6:50 · Dec 22"), "{all}");
        assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
        // What comes after is nobody's.
        t.shell.event(s, json!({ "event": "_lost" }));
        t.flush();
        assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    }

    #[test]
    fn a_players_season_opens_over_the_game() {
        let mut t = tonight();
        t.run("view spurs");
        t.keys("\r");
        assert_eq!(t.host.calls_of("stats"), [json!({ "nbaId": WEMBY })]);
        shown(&t, "VICTOR WEMBANYAMA");
        t.keys("q");
        shown(&t, "Q3 7:23");
        // ⌃C leaves from anywhere, the season too.
        t.keys("\r").keys("\x03");
        assert!(!t.vt.screen().alternate_screen());
        assert_eq!(t.host.calls_of("plays_stop").len(), 1);
        // One that can't be read is said, over the game.
        t.host
            .answer("stats", |_| Err(Failure::new("the API is down")));
        t.run("view spurs").keys("\r");
        shown(&t, "the API is down");
        shown(&t, "Q3 7:23");
    }

    #[test]
    fn a_search_is_pasted_with_its_words_apart() {
        let mut t = tonight();
        t.run("view spurs");
        t.keys("/\x1b[200~spurs\r\n\tdunk\x1b[201~");
        shown(&t, "Plays · \"spurs   dunk\"");
        shown(&t, "makes alley-oop dunk");
    }

    #[test]
    fn a_player_named_has_the_cursor_and_stands_out() {
        let mut t = tonight();
        t.run("view game flagg");
        assert_eq!(t.host.calls_of("mode"), [json!({ "view": "SAS at DAL" })]);
        shown(&t, "▸Cooper Flagg");
    }

    #[test]
    fn a_team_that_is_off_shows_its_last_game() {
        let mut t = tonight();
        t.host.answer("team_games", |a| {
            assert_eq!(a["team"], "OKC");
            Ok(json!({ "schedule": [
                { "date": "2026-12-18", "opponent": "DEN", "status": "final" },
                { "date": "2026-12-20", "opponent": "DET", "status": "final" },
                { "date": "2026-12-23", "opponent": "MIN", "status": "scheduled" },
            ] }))
        });
        let mut last = game("0022600380", "DET", "OKC", "final");
        last["game_date"] = json!("2026-12-20");
        t.host.answer("games", move |a| {
            Ok(match a["date"].as_str() {
                Some(d) => {
                    json!({ "date": d, "games": [last] })
                }
                None => {
                    json!({ "date": "2026-12-22", "games": [game(GAME, "SAS", "DAL", "in_progress")] })
                }
            })
        });
        t.run("view thunder");
        assert_eq!(t.host.calls_of("mode"), [json!({ "view": "DET at OKC" })]);
        // Nothing of it changes, so no stream is held.
        assert!(t.host.calls_of("plays").is_empty());
        shown(&t, "Dec 20");
        t.keys("q");
        assert!(t.host.calls_of("plays_stop").is_empty());
        assert!(
            t.all().contains("DET 78 OKC 71 · Final · Dec 20"),
            "{}",
            t.all()
        );
    }

    #[test]
    fn a_night_is_named_in_words() {
        let mut t = tonight();
        t.host.answer("terminal", |a| {
            assert_eq!(a["query"], json!({ "when": "yesterday" }));
            Ok(json!({ "date": "2026-12-21" }))
        });
        t.host.answer("games", |a| {
            Ok(match a["date"].as_str() {
                Some(d) => {
                    json!({ "date": d, "games": [game("0022600390", "SAS", "NOP", "final")] })
                }
                None => json!({ "date": "2026-12-22", "games": [] }),
            })
        });
        t.run("view game yesterday");
        assert_eq!(t.host.calls_of("mode"), [json!({ "view": "SAS at NOP" })]);
        t.keys("q").run("view lakers yesterday");
        let all = t.all();
        assert!(
            all.contains("view: the Lakers don't play on Dec 21"),
            "{all}"
        );
        // And a night with none says so.
        t.run("view game");
        let all = t.all();
        assert!(all.contains("view: no games tonight"), "{all}");
        assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    }

    #[test]
    fn alone_it_says_what_there_is_to_view() {
        let mut t = tonight();
        t.run("view");
        let all = t.all();
        assert!(all.contains("view wembanyama"), "{all}");
        assert!(all.contains("view game"), "{all}");
        assert!(t.host.calls_of("mode").is_empty());
        t.run("clear").run("help view");
        assert!(t.all().contains("view player washington"), "{}", t.all());
    }

    #[test]
    fn a_lost_stream_is_read_around() {
        let mut t = tonight();
        t.run("view spurs");
        up(&mut t);
        let reads = t.host.calls_of("games").len();
        push(&mut t, json!({ "event": "_lost" }));
        assert_eq!(t.host.calls_of("sleep"), [json!({ "ms": 30_000 })]);
        shown(&t, "connecting");
        t.host.release("sleep", Ok(Value::Null));
        t.host.hold("sleep");
        t.flush();
        assert_eq!(t.host.calls_of("games").len(), reads + 1);
        assert_eq!(t.host.calls_of("sleep").len(), 2);
        up(&mut t);
        shown(&t, "● live");
    }

    #[test]
    fn tab_names_games_and_players() {
        let mut t = tonight();
        let row = |t: &mut Term, keys: &str| {
            t.keys("\x15").keys(keys);
            t.cursor_row().1.replace("/paint-beasts ❯ ", "")
        };
        assert_eq!(row(&mut t, "view ga\t"), "view game");
        assert!(row(&mut t, "view wem\t").starts_with("view Victor Wembanyama"));
        assert!(row(&mut t, "view game spu\t").starts_with("view game Spurs"));
        assert!(row(&mut t, "view Spurs y\t").starts_with("view Spurs yesterday"));
        assert!(row(&mut t, "view player coo\t").starts_with("view player Cooper Flagg"));
        // The kinds of play are `plays`' own.
        assert_eq!(row(&mut t, "view game rebo\t"), "view game rebo");
        // A team of yours by its folder's name, and after `matchup` the days of its week.
        assert_eq!(row(&mut t, "view pai\t"), "view paint-beasts");
        let mut t = matched();
        assert_eq!(row(&mut t, "view match\t"), "view matchup");
        assert_eq!(row(&mut t, "view matchup we\t"), "view matchup wed");
        // It takes no player's name, so none is looked up.
        assert_eq!(row(&mut t, "view matchup wem\t"), "view matchup wem");
        assert_eq!(t.host.calls_of("search").len(), 0);
    }

    /// A shell in the folder of a team whose matchup reads.
    fn matched() -> Term {
        let t = term_in(matchup_view::week(), json!([]), vec![]);
        t.host.answer("games", |_| Ok(matchup_view::tonight()));
        t.host.answer("terminal", |a| {
            let day = a["query"]["day"].as_u64().unwrap_or(1) as usize;
            Ok(matchup_view::matchup(day, 52.0))
        });
        t
    }

    #[test]
    fn the_matchup_opens_and_follows_every_game() {
        let mut t = matched();
        t.run("view matchup");
        let named = json!({ "view": "Paint Beasts v Lvl. 9 Ogres" });
        assert_eq!(t.host.calls_of("mode"), [named]);
        shown(&t, "Tue 12/22 · You 52.0");
        shown(&t, "62% to win");
        let call = &t.host.calls_of("plays")[0];
        assert_eq!(call["games"].as_array().unwrap().len(), 3);
        assert_eq!(call["sheet"], json!(true));
        let read = json!({ "teamId": 7, "what": "matchup", "query": { "day": 1 } });
        assert_eq!(t.host.calls_of("terminal"), [read]);
        up(&mut t);
        shown(&t, "● live");
        // A push of one of its players' lines has the points read.
        t.host
            .answer("terminal", |_| Ok(matchup_view::matchup(1, 55.0)));
        let sheet = json!({ "game_date": "2026-12-22", "games": [], "lines": [
            { "player_id": WEMBY, "game_id": "0022600400", "pts": 27 },
        ]});
        push(&mut t, json!({ "event": "lines", "data": sheet }));
        shown(&t, "V. Wembanyama +3.0");
        // Closed, the prompt is back under where the matchup stands.
        t.keys("q");
        let all = t.all();
        assert!(
            all.contains("Paint Beasts 403.5 v Lvl. 9 Ogres 398.0"),
            "{all}"
        );
        assert!(all.contains("projected 1,412.5 v 1,380.0"), "{all}");
        assert_eq!(t.host.calls_of("plays_stop").len(), 1);
        assert!(t.cursor_row().1.starts_with("/paint-beasts ❯"));
    }

    #[test]
    fn a_matchup_is_named_by_its_team_or_its_day() {
        let day = |line: &str| {
            let mut t = matched();
            t.run(line);
            let asked = t.host.calls_of("terminal");
            assert_eq!(asked.len(), 1, "{line}: {}", t.all());
            assert_eq!(asked[0]["teamId"], json!(7));
            asked[0]["query"]["day"].as_u64().unwrap()
        };
        assert_eq!(day("view ."), 1);
        assert_eq!(day("view paint beasts"), 1);
        assert_eq!(day("view paint-beasts"), 1);
        assert_eq!(day("view ~/paint-beasts/mon"), 0);
        assert_eq!(day("view matchup wed"), 2);
        assert_eq!(day("view matchup tomorrow"), 2);
        // A player asked for as one is a player, whatever your teams are called.
        for line in ["view player paint beasts", "view season paint beasts"] {
            let mut t = matched();
            t.run(line);
            assert!(t.host.calls_of("terminal").is_empty(), "{}", t.all());
        }
        // A day's folder is its day.
        let mut t = matched();
        t.run("cd mon").run("view matchup");
        assert_eq!(t.host.calls_of("terminal")[0]["query"]["day"], json!(0));
        // On one line with the `cd` that leads there (James, 2026-12-24).
        let mut t = matched();
        t.run("cd ~").run("cd paint-beasts && view matchup");
        let named = json!({ "view": "Paint Beasts v Lvl. 9 Ogres" });
        assert_eq!(t.host.calls_of("mode"), [named]);
        t.keys("q");
        assert!(t.cursor_row().1.starts_with("/paint-beasts ❯"));
    }

    #[test]
    fn a_matchup_that_cant_open_says_why() {
        let says = |line: &str| {
            let mut t = matched();
            t.run(line);
            assert!(t.host.calls_of("mode").is_empty(), "{line}");
            t.all()
        };
        assert!(says("view matchup sun").contains("no day sun"));
        assert!(says("view ~/nobody").contains("no such place: /nobody"));
        assert!(says("view ~").contains("that is no lineup"));
        let mut t = matched();
        t.run("cd ~").run("view matchup");
        assert!(t.all().contains("that needs a team"), "{}", t.all());
        let mut t = matched();
        t.run("view matchup | head");
        assert!(t.all().contains("matchup prints it"), "{}", t.all());
        // Tonight's games not read, there is nothing to follow it by.
        let mut t = matched();
        let down = Failure {
            message: "no answer".into(),
            ..Default::default()
        };
        t.host.answer("games", move |_| Err(down.clone()));
        t.run("view matchup");
        assert!(t.all().contains("no answer"), "{}", t.all());
        assert!(t.host.calls_of("mode").is_empty());
    }
}
