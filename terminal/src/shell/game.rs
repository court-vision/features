//! `view`: everything that takes the whole screen. A player's season (`view wembanyama`), or one of a
//! night's games, live (`view spurs`, `view sas@dal`, `view game`): the box scores, the plays, the
//! margin (`game_view.rs`). What reads inline is a command of its own (`stats`, `plays`, `games`).
//!
//! The game's command asks for what the view wants read and hands it each answer, and holds one
//! stream of the live wire while the night has a game to come or on: the night's sheet and every
//! game's plays.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Value};

use super::cmds::{name_player, read_stats, read_team};
use super::dime::Clock;
use super::game_view::{GameView, Want};
use super::paths::{
    all_players, fold, player_note, tab_players, Candidate, CompleteIn, Completion, ShellPlayer,
    Where,
};
use super::plays::{
    self, day_text, game_for, night, pair_of, result, team_of, Game, Look, Night, People, Person,
    Side,
};
use super::print::{bold, dim, err, mid, note, plain, Block, Doc, Table};
use super::{Cx, Failure};
use crate::data::ViewInput;

/// The words that say which kind of view is meant, for a name that could be either.
const KINDS: [(&str, &str); 2] = [
    ("game", "a game: tonight's, or a team's or player's, live"),
    ("player", "a player's season"),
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
        "player" | "season" => (Some("player"), &args[1..]),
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
    } else {
        Asked::Player(name)
    }
}

pub(crate) async fn run(cx: &Cx, args: &[String]) {
    let asked = asked(args);
    if cx.batch() && asked != Asked::Nothing {
        let instead = match &asked {
            Asked::Game { name, .. } if name.is_empty() => "games prints the night".to_string(),
            Asked::Game { name, .. } => format!("plays {name} prints the game"),
            Asked::Player(q) => format!("stats {q} prints him"),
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
    let read: Value = cx.get("terminal", args).await.map_err(|f| f.message)?;
    let date = read["date"].as_str().map(str::to_string);
    date.ok_or_else(|| format!("no night named {word}"))
}

/// Your matchup's players, where the prompt is in a team: they stand out.
async fn matchup(cx: &Cx) -> Option<(People, Vec<ShellPlayer>)> {
    let team = cx.cwd_team()?;
    let week = read_team(cx, &team, "view").await?;
    let mut people = People::new();
    for p in &week.players {
        let side = match p.r#where {
            Where::Roster => Side::Yours,
            Where::Opp => Side::Theirs,
            Where::Fa => continue,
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
    for p in players.iter().filter(|p| p.r#where != Where::Fa) {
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
    cx.live(vec![note("finding the game…")]);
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
    let look = cx.st(|s| Look {
        cols: s.cols,
        origin: s.origin.clone(),
        clock: Clock {
            offset_min: s.tz_offset,
            name: s.tz_name.clone(),
        },
    });
    let ids: Vec<String> = all.games.iter().filter_map(|g| g.game_id.clone()).collect();
    let mut view = GameView::new(all, at, going, people, look);
    if let Some((team, id, _)) = &him {
        view.point(team, *id);
    }
    show(cx, view, going.then_some(ids)).await;
}

/// The view on the screen until it is closed: it is handed what it asks for and what is pushed.
async fn show(cx: &Cx, view: GameView, follow: Option<Vec<String>>) {
    let stream = cx.stream();
    let title = view.title();
    let view = Rc::new(RefCell::new(view));
    cx.show(view.clone(), &title, Some(stream));
    ask(cx, &view, stream);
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
            ask(cx, &view, stream);
            cx.redraw();
        })
        .await;
    if held {
        cx.tell("plays_stop", json!({ "stream": stream }));
    }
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

/// Asks for everything the view wants, each answer an event of its stream.
fn ask(cx: &Cx, view: &Rc<RefCell<GameView>>, stream: u32) {
    let wants = view.borrow_mut().wants();
    for want in wants {
        let named = |i: usize| view.borrow().named(i);
        match want {
            Want::Title(title) => cx.tell("mode", json!({ "view": title })),
            Want::Detail(i) | Want::Plays(i) => {
                let (date, id) = named(i);
                let (kind, event) = match want {
                    Want::Plays(_) => ("game_plays", "_plays"),
                    _ => ("game_detail", "_detail"),
                };
                let args = json!({ "date": date, "gameId": id });
                cx.call_into(stream, kind, args, answered(event, json!({ "game": id })));
            }
            Want::Out(i, side) => {
                let (_, id) = named(i);
                let args = json!({ "team": view.borrow().team(i, side) });
                let to = json!({ "game": id, "side": side });
                cx.call_into(stream, "team_live", args, answered("_out", to));
            }
            Want::Player(id) => {
                let to = json!({ "id": id });
                let args = json!({ "nbaId": id });
                cx.call_into(stream, "stats", args, answered("_player", to));
            }
            Want::Night => {
                let args = json!({ "date": null });
                cx.call_into(stream, "games", args, answered("_night", json!({})));
            }
            Want::Again(what, i, ms) => {
                let (_, id) = named(i);
                let to = json!({ "game": id, "what": what });
                cx.call_into(stream, "sleep", json!({ "ms": ms }), answered("_again", to));
            }
            Want::Tick(ms) => {
                let args = json!({ "ms": ms });
                cx.call_into(stream, "sleep", args, answered("_tick", json!({})));
            }
        }
    }
}

/// An answer as an event: `to` says what was asked, and `data` or `message` what came of it.
fn answered(
    event: &'static str,
    mut to: Value,
) -> impl FnOnce(Result<Value, Failure>) -> Value + 'static {
    move |a| {
        to["event"] = json!(event);
        match a {
            Ok(data) => to["data"] = data,
            Err(f) => to["message"] = json!(f.message),
        }
        to
    }
}

// ---------------------------------------------------------------------------
// Tab
// ---------------------------------------------------------------------------

/// What Tab offers after `view`: the two kinds, the NBA's teams and the players its week names; after
/// `view player` the players alone. `arg` is where the words after the command start.
pub(super) fn complete(c: &CompleteIn, arg: usize, word: usize) -> Option<Completion> {
    let typed = &c.line[arg..];
    let (kind, rest) = match typed.split_once(' ') {
        Some((k, _)) if KINDS.iter().any(|(n, _)| *n == fold(k)) => {
            let rest =
                arg + k.len() + (typed.len() - k.len() - typed[k.len()..].trim_start().len());
            (Some(fold(k)), rest)
        }
        _ => (None, arg),
    };
    if kind.as_deref() == Some("player") {
        let q = &c.line[rest..];
        let hits = if q.trim().is_empty() {
            all_players(c.players)
        } else {
            tab_players(c.players, q)
        };
        let candidates: Vec<Candidate> = hits
            .into_iter()
            .take(super::paths::PICK_MAX)
            .map(|p| Candidate {
                value: p.name.clone(),
                label: p.name.clone(),
                note: Some(player_note(p)),
            })
            .collect();
        return (!candidates.is_empty()).then_some(Completion {
            start: rest,
            candidates,
        });
    }
    let names = plays::complete(c, rest, word.max(rest));
    if kind.is_some() {
        return names;
    }
    // A kind is offered while its first word is typed.
    let q = fold(typed);
    let kinds: Vec<Candidate> = KINDS
        .iter()
        .filter(|(k, _)| !typed.contains(' ') && k.starts_with(&q))
        .map(|(k, about)| Candidate {
            value: format!("{k} "),
            label: (*k).into(),
            note: Some((*about).into()),
        })
        .collect();
    match names {
        Some(names) if names.start == arg => {
            let candidates = kinds.into_iter().chain(names.candidates).collect();
            Some(Completion {
                start: arg,
                candidates,
            })
        }
        Some(names) if kinds.is_empty() => Some(names),
        _ => (!kinds.is_empty()).then_some(Completion {
            start: arg,
            candidates: kinds,
        }),
    }
}
