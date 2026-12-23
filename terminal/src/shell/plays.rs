//! `plays`: a game's plays as they happen, printed downward like a log being followed. A team follows
//! its game (tonight's, else its latest), players follow their own plays in theirs, a team's folder
//! follows the players of that matchup over all of tonight's games, and anywhere else it is every
//! game tonight. Words after that keep only some kinds of play: `plays spurs rebounds`.
//!
//! The host reads and listens; what the answers mean is worked out here, once, for the pane and the
//! command line. It answers three reads as the API serves them (`games`, `team_games`,
//! `game_plays`) and holds one stream (`plays`) that says when it is up, when it dropped, and each
//! change to a game's plays as the live wire pushed it. A change carries the revision it leads to:
//! the next one is laid over the plays held, one already held is nothing new, and any other means a
//! change was missed, so the game is read again. It is also read each time the stream comes up,
//! since nothing says what was pushed while it was down. Nothing here asks on a timer.
//!
//! What is printed stays printed: a play the league changes afterwards is printed again only when
//! what happened changed, and one it took back is said in a line.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::poll_fn;
use std::rc::Rc;
use std::task::Poll;

use serde::Deserialize;
use serde_json::{json, Value};

use super::cmds::{name_player, read_team};
use super::dime::{epoch_seconds, Clock};
use super::find::Find;
use super::paths::{
    all_players, fold, player_note, tab_players, Candidate, CompleteIn, Completion, ShellPlayer,
    Where, PICK_MAX,
};
use super::print::{
    acc, app_link, bold, dim, down, err, live, mid, note, plain, tone, warn, Block, Doc, Seg,
};
use super::{Cx, Failure, Interrupt};

/// Past plays printed first: of the one game named, and of each when there are several.
const PAST_ONE: usize = 12;
const PAST_EACH: usize = 3;
/// How long the first read waits for the stream to come up, so one read covers what came before it.
const UP_WAIT_MS: u32 = 1500;
/// A read that failed is asked again this much later, then twice that, and so on, this many times.
const RETRY_MS: u32 = 4000;
const RETRIES: u32 = 4;
/// A game that hasn't begun this long after its time was put off.
const PUT_OFF_S: i64 = 3 * 3600;

/// The flags, for Tab once `-` is typed and for `help plays`.
pub(super) const FLAGS: [(&str, &str); 4] = [
    ("--scoring", "only the plays that put points on the board"),
    (
        "--all",
        "every play: of a player's whole game, or of every game tonight",
    ),
    ("--once", "what has happened so far, without following"),
    ("-n", "how many past plays of each game first: -n 20"),
];

// ---------------------------------------------------------------------------
// The kinds of play
// ---------------------------------------------------------------------------

/// A kind of play that can be asked for, the same nine as on Scout's game sheet: the box score's
/// columns, then fouls and substitutions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Scoring,
    Threes,
    Rebounds,
    Assists,
    Steals,
    Blocks,
    Turnovers,
    Fouls,
    Subs,
}

impl Kind {
    pub(super) const ALL: [Kind; 9] = [
        Kind::Scoring,
        Kind::Threes,
        Kind::Rebounds,
        Kind::Assists,
        Kind::Steals,
        Kind::Blocks,
        Kind::Turnovers,
        Kind::Fouls,
        Kind::Subs,
    ];

    /// The word it is asked for by.
    pub(super) fn word(self) -> &'static str {
        self.words()[0]
    }

    /// Its word, then what else people write for it: one of them, and the box score's column.
    pub(super) fn words(self) -> &'static [&'static str] {
        match self {
            Kind::Scoring => &["scoring", "points", "pts"],
            Kind::Threes => &["threes", "three", "3s", "3pm"],
            Kind::Rebounds => &["rebounds", "rebound", "reb"],
            Kind::Assists => &["assists", "assist", "ast"],
            Kind::Steals => &["steals", "steal", "stl"],
            Kind::Blocks => &["blocks", "block", "blk"],
            Kind::Turnovers => &["turnovers", "turnover", "tov"],
            Kind::Fouls => &["fouls", "foul", "pf"],
            Kind::Subs => &["subs", "sub", "substitutions"],
        }
    }

    pub(super) fn about(self) -> &'static str {
        match self {
            Kind::Scoring => "the plays that put points on the board",
            Kind::Threes => "threes made",
            Kind::Rebounds => "rebounds, a team's included",
            Kind::Assists => "baskets someone set up",
            Kind::Steals => "steals",
            Kind::Blocks => "blocked shots",
            Kind::Turnovers => "turnovers, a team's included",
            Kind::Fouls => "fouls, by who committed them",
            Kind::Subs => "who came on and who went off",
        }
    }

    fn of(word: &str) -> Option<Kind> {
        let w = fold(word);
        Kind::ALL
            .into_iter()
            .find(|k| k.words().contains(&w.as_str()))
    }

    fn is(self, p: &Play) -> bool {
        match self {
            Kind::Scoring => p.points > 0,
            Kind::Threes => p.points == 3,
            Kind::Rebounds => p.kind == "rebound",
            Kind::Assists => p.passer().is_some(),
            Kind::Steals => p.kind == "steal",
            Kind::Blocks => p.kind == "block",
            Kind::Turnovers => p.kind == "turnover",
            Kind::Fouls => p.kind == "foul",
            Kind::Subs => p.kind == "substitution",
        }
    }

    /// Whose the box score counts it as: an assist is the passer's, the rest whose play it is.
    fn whose(self, p: &Play) -> Option<i64> {
        match self {
            Kind::Assists => p.passer(),
            _ => p.player_id,
        }
    }
}

/// "threes, steals and blocks".
pub(super) fn said(kinds: &[Kind], and: &str) -> String {
    let words: Vec<&str> = kinds.iter().map(|k| k.word()).collect();
    match words.as_slice() {
        [most @ .., last] if !most.is_empty() => format!("{} {and} {last}", most.join(", ")),
        _ => words.concat(),
    }
}

// ---------------------------------------------------------------------------
// What was asked
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
struct Ask {
    /// A team, two of them, or players.
    names: Vec<String>,
    kinds: Vec<Kind>,
    scoring: bool,
    all: bool,
    once: bool,
    past: Option<usize>,
}

fn parse(args: &[String]) -> Result<Ask, String> {
    let mut ask = Ask::default();
    let mut name: Vec<&str> = vec![];
    let mut words = args.iter().map(String::as_str);
    let mut kinds = vec![];
    while let Some(w) = words.next() {
        match w {
            "--scoring" => ask.scoring = true,
            "--all" => ask.all = true,
            "--once" => ask.once = true,
            _ if w.starts_with("-n") => {
                let n = match &w[2..] {
                    "" => words.next().unwrap_or(""),
                    n => n.trim_start_matches('='),
                };
                ask.past = Some(
                    n.parse()
                        .map_err(|_| "-n takes a number: plays wembanyama -n 20".to_string())?,
                );
            }
            _ if w.starts_with('-') && w.len() > 1 => {
                return Err(format!("no flag {w}: --scoring, --all, --once or -n 20"))
            }
            _ => match Kind::of(w) {
                Some(k) => kinds.push(k),
                None => name.push(w),
            },
        }
    }
    if ask.scoring && ask.all {
        return Err("--scoring or --all, not both".into());
    }
    if let (Some(k), true) = (kinds.first(), ask.all) {
        return Err(format!("{} or --all, not both", k.word()));
    }
    // Each once, in their own order.
    ask.kinds = Kind::ALL
        .into_iter()
        .filter(|k| kinds.contains(k))
        .collect();
    ask.names = name
        .join(" ")
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(ask)
}

/// An NBA team: its code, where it is from, its name, and what else people write for it (other
/// sites' codes among them).
pub(super) struct Team {
    pub(super) code: &'static str,
    pub(super) city: &'static str,
    pub(super) nick: &'static str,
    pub(super) also: &'static [&'static str],
}

const fn team(
    code: &'static str,
    city: &'static str,
    nick: &'static str,
    also: &'static [&'static str],
) -> Team {
    Team {
        code,
        city,
        nick,
        also,
    }
}

const TEAMS: [Team; 30] = [
    team("ATL", "Atlanta", "Hawks", &[]),
    team("BOS", "Boston", "Celtics", &[]),
    team("BKN", "Brooklyn", "Nets", &["bk", "brk"]),
    team("CHA", "Charlotte", "Hornets", &["cho"]),
    team("CHI", "Chicago", "Bulls", &[]),
    team("CLE", "Cleveland", "Cavaliers", &["cavs"]),
    team("DAL", "Dallas", "Mavericks", &["mavs"]),
    team("DEN", "Denver", "Nuggets", &["nugs"]),
    team("DET", "Detroit", "Pistons", &[]),
    team("GSW", "Golden State", "Warriors", &["gs", "dubs"]),
    team("HOU", "Houston", "Rockets", &[]),
    team("IND", "Indiana", "Pacers", &[]),
    team("LAC", "Los Angeles", "Clippers", &["la clippers", "clips"]),
    team("LAL", "Los Angeles", "Lakers", &["la lakers"]),
    team("MEM", "Memphis", "Grizzlies", &["grizz"]),
    team("MIA", "Miami", "Heat", &[]),
    team("MIL", "Milwaukee", "Bucks", &[]),
    team(
        "MIN",
        "Minnesota",
        "Timberwolves",
        &["wolves", "t-wolves", "twolves"],
    ),
    team("NOP", "New Orleans", "Pelicans", &["no", "pels"]),
    team("NYK", "New York", "Knicks", &["ny"]),
    team("OKC", "Oklahoma City", "Thunder", &[]),
    team("ORL", "Orlando", "Magic", &[]),
    team("PHI", "Philadelphia", "76ers", &["sixers", "philly"]),
    team("PHX", "Phoenix", "Suns", &["pho"]),
    team("POR", "Portland", "Trail Blazers", &["blazers"]),
    team("SAC", "Sacramento", "Kings", &[]),
    team("SAS", "San Antonio", "Spurs", &["sa"]),
    team("TOR", "Toronto", "Raptors", &["raps"]),
    team("UTA", "Utah", "Jazz", &["utah"]),
    team("WAS", "Washington", "Wizards", &["wsh", "wiz"]),
];

/// The NBA team a whole name names: its code, city, name, or both ("san antonio spurs").
pub(super) fn team_of(name: &str) -> Option<&'static Team> {
    let q = fold(name.trim());
    let q = q.strip_prefix("the ").unwrap_or(&q);
    let named = |t: &&Team| {
        q == fold(t.code)
            || q == fold(t.nick)
            || q == format!("{} {}", fold(t.city), fold(t.nick))
            || t.also.contains(&q)
    };
    // Two teams share Los Angeles: it names neither.
    let mut from = TEAMS.iter().filter(|t| q == fold(t.city));
    TEAMS
        .iter()
        .find(named)
        .or_else(|| from.next().filter(|_| from.next().is_none()))
}

/// The two teams of a game: "sas@dal", "spurs at mavs", "sas dal".
pub(super) fn pair_of(name: &str) -> Option<(&'static Team, &'static Team)> {
    let spaced = name.replace('@', " @ ");
    let mut words: Vec<&str> = spaced.split_whitespace().collect();
    if words.len() == 1 {
        words = words[0].split('-').collect();
    }
    let between = |w: &str| {
        matches!(
            fold(w).as_str(),
            "@" | "at" | "v" | "v." | "vs" | "vs." | "-"
        )
    };
    (1..words.len()).find_map(|i| {
        let first = team_of(&words[..i].join(" "))?;
        let rest = &words[i..];
        let rest = if between(rest[0]) { &rest[1..] } else { rest };
        let second = team_of(&rest.join(" "))?;
        (first.code != second.code).then_some((first, second))
    })
}

// ---------------------------------------------------------------------------
// The host's answers
// ---------------------------------------------------------------------------

/// A night's games (`GET /v1/games/{date}`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Night {
    pub(super) date: String,
    pub(super) games: Vec<Game>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Game {
    pub(super) game_id: Option<String>,
    pub(super) game_date: String,
    pub(super) home_team: String,
    pub(super) away_team: String,
    pub(super) home_score: Option<i64>,
    pub(super) away_score: Option<i64>,
    /// `scheduled`, `in_progress` or `final`
    pub(super) status: String,
    /// "19:30"
    pub(super) start_time_et: Option<String>,
    /// Where the clock stands ("PT07M23.00S"), once it has tipped.
    pub(super) period: Option<i64>,
    pub(super) game_clock: Option<String>,
    pub(super) arena: Option<String>,
}

impl Game {
    pub(super) fn has(&self, team: &str) -> bool {
        self.home_team == team || self.away_team == team
    }

    pub(super) fn name(&self) -> String {
        format!("{} at {}", self.away_team, self.home_team)
    }
}

/// A team's season (`GET /v1/teams/{team}/schedule`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Season {
    schedule: Vec<Fixture>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Fixture {
    date: String,
    opponent: String,
    status: String,
}

/// One play (`GET /v1/games/{date}/{game_id}/plays`, and the live wire's changes): only what is
/// read here.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(super) struct Play {
    /// Names the play in its game; its place is `position`.
    pub(super) play_id: i64,
    pub(super) position: i64,
    pub(super) period: i64,
    /// "PT07M23.00S"
    pub(super) clock: String,
    /// When it happened, by the league's clock ("2026-12-23T01:42:10Z").
    pub(super) happened_at: Option<String>,
    pub(super) kind: String,
    pub(super) team: Option<String>,
    pub(super) player_id: Option<i64>,
    /// "V. Wembanyama"
    pub(super) player: Option<String>,
    /// "makes alley-oop dunk"
    pub(super) words: String,
    /// "4 pts, S. Castle assist"
    pub(super) note: Option<String>,
    pub(super) made: Option<bool>,
    pub(super) points: i64,
    pub(super) home_score: i64,
    pub(super) away_score: i64,
    /// Everyone in it, by NBA id: whose it is, the assister, the fouled.
    pub(super) players: Vec<i64>,
}

impl Play {
    fn has(&self, id: i64) -> bool {
        self.player_id == Some(id) || self.players.contains(&id)
    }

    /// Who set a basket up: the other player in it.
    fn passer(&self) -> Option<i64> {
        let others = self.players.iter().find(|id| self.player_id != Some(**id));
        others
            .copied()
            .filter(|_| self.made == Some(true) && self.points > 1)
    }

    /// Whether the league says something else of this play now than `before`. It writes a play down
    /// in a hurry and fills it in seconds later ("misses shot", then "misses 13-ft fadeaway
    /// jumper"; a three, then who passed; a team's turnover, then whose), which is no correction,
    /// and neither is what other plays decide: the score after it, his totals so far, and where in
    /// the game it is told.
    fn corrects(&self, before: &Play) -> bool {
        let shot = matches!(self.kind.as_str(), "2pt" | "3pt");
        // Nobody's yet: "team turnover".
        let was = match before.player_id {
            None => before.words.trim_start_matches("team "),
            Some(_) => &before.words,
        };
        self.kind != before.kind
            || self.made != before.made
            || self.points != before.points
            || (before.team.is_some() && self.team != before.team)
            || (before.player_id.is_some() && self.player_id != before.player_id)
            || before.players.iter().any(|id| !self.players.contains(id))
            // How a shot was taken is only ever told better.
            || !(shot || fills_in(was, &self.words) || fills_in(&self.words, was))
    }
}

/// Whether `longer` is `shorter` with words put in, whatever the distances.
fn fills_in(shorter: &str, longer: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split_whitespace()
            .filter(|w| !w.starts_with(|c: char| c.is_ascii_digit()))
            .map(|w| w.trim_end_matches(',').to_owned())
            .collect()
    };
    let longer = words(longer);
    let mut left = longer.iter();
    words(shorter).iter().all(|w| left.any(|l| l == w))
}

/// A game's plays as held, oldest first. `rev` goes up by one with each change; 0 before the first.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub(super) struct Plays {
    pub(super) rev: i64,
    pub(super) r#final: bool,
    pub(super) plays: Vec<Play>,
}

/// One change to a game's plays (the live wire's `plays` event: typestry's `PlaysChange`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Change {
    pub(super) game_id: String,
    pub(super) rev: i64,
    pub(super) r#final: bool,
    pub(super) plays: Vec<Play>,
    pub(super) gone: Vec<i64>,
}

/// What a change is to the plays held.
#[derive(Debug, PartialEq)]
pub(super) enum Laid {
    /// One they have already.
    Held,
    /// A change before it was missed: only a read of the whole game mends that.
    Missed,
    Next(Plays),
}

pub(super) fn lay(held: &Plays, change: &Change) -> Laid {
    if change.rev <= held.rev {
        return Laid::Held;
    }
    if change.rev != held.rev + 1 {
        return Laid::Missed;
    }
    let over: HashSet<i64> = change
        .plays
        .iter()
        .map(|p| p.play_id)
        .chain(change.gone.iter().copied())
        .collect();
    let mut plays: Vec<Play> = held
        .plays
        .iter()
        .filter(|p| !over.contains(&p.play_id))
        .chain(&change.plays)
        .cloned()
        .collect();
    plays.sort_by_key(|p| p.position);
    Laid::Next(Plays {
        rev: change.rev,
        r#final: change.r#final,
        plays,
    })
}

// ---------------------------------------------------------------------------
// The games followed
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Side {
    /// The player `plays` was asked for: his plays stand out in his game.
    Asked,
    Yours,
    Theirs,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Person {
    pub(super) name: String,
    pub(super) side: Side,
}

/// The players who stand out, by NBA id.
pub(super) type People = HashMap<i64, Person>;

/// Which plays are printed: any of some kinds, and everyone's, one side's or some players'. The
/// same as Scout's filters (the frontend's `src/lib/game-plays.ts`).
#[derive(Debug, Clone, Default)]
pub(super) struct Keep {
    /// None is every play.
    pub(super) kinds: Vec<Kind>,
    /// Only this team's.
    pub(super) team: Option<String>,
    /// Only those of `people`: the plays they are in, or with kinds the ones that count for them.
    pub(super) theirs_only: bool,
    pub(super) people: People,
    /// Only those with every word that was typed (a full-screen view's `/`).
    pub(super) find: Find,
}

impl Keep {
    pub(super) fn takes(&self, p: &Play) -> bool {
        // The game's own end is said once, with the score.
        p.kind != "game"
            && (self.team.is_none() || p.team == self.team)
            && if self.kinds.is_empty() {
                let his = |id: &i64| self.people.contains_key(id);
                !self.theirs_only || p.player_id.iter().chain(&p.players).any(his)
            } else {
                self.kinds
                    .iter()
                    .any(|k| k.is(p) && (!self.theirs_only || self.counts(*k, p).is_some()))
            }
            && self.find.takes(p)
    }

    /// Which of `people` a play of a kind counts for.
    fn counts(&self, kind: Kind, p: &Play) -> Option<i64> {
        let his = kind.whose(p).filter(|_| kind.is(p));
        his.filter(|id| self.people.contains_key(id))
    }

    /// Whether the league has since put one of `people` in the play: his assist, credited late.
    fn credits(&self, before: &Play, now: &Play) -> bool {
        if self.kinds.is_empty() {
            let mut all = self.people.keys();
            return all.any(|id| now.has(*id) && !before.has(*id));
        }
        self.kinds.iter().any(|k| {
            let his = self.counts(*k, now);
            his.is_some() && his != self.counts(*k, before)
        })
    }

    /// Two teams' players, told apart: a matchup, not players who were named.
    fn matchup(&self) -> bool {
        self.people.values().any(|m| m.side != Side::Asked)
    }

    /// "no steals or blocks by Victor Wembanyama": what is missing where nothing is kept.
    pub(super) fn none(&self) -> String {
        let what = match self.kinds.as_slice() {
            [] => "plays".into(),
            kinds => said(kinds, "or"),
        };
        let mut asked = self.people.values().filter(|m| m.side == Side::Asked);
        let by = match (&self.team, asked.next(), asked.next()) {
            (Some(code), ..) => match team_of(code) {
                Some(t) => format!(" by the {}", t.nick),
                None => String::new(),
            },
            _ if !self.theirs_only => String::new(),
            (None, Some(one), None) => format!(" by {}", one.name),
            (None, Some(_), Some(_)) => " by any of them".into(),
            (None, None, _) => " by your players or theirs".into(),
        };
        format!("no {what}{by}{}", self.find.said())
    }
}

/// A line to print.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Line {
    /// Over a game's past plays: which one, and where it stands.
    Head(usize),
    Play {
        game: usize,
        play: Play,
        /// The league changed it after it was printed.
        corrected: bool,
        /// Under its game's head, which names the game.
        headed: bool,
    },
    /// One side's substitutions in a row.
    Subs {
        game: usize,
        plays: Vec<Play>,
        headed: bool,
    },
    /// The league took it back: as it was printed.
    Gone {
        game: usize,
        play: Play,
    },
    Final(usize),
    /// Games not followed, in a line: over, or still to tip.
    Finals,
    ToTip,
    Said(String),
    Failed(String),
}

/// A game and what is held of it.
#[derive(Debug, Default)]
struct Followed {
    game: Game,
    held: Plays,
    /// A read is out, and changes wait for it; `again` when the stream came up meanwhile, as the
    /// read may have left before it did.
    reading: bool,
    again: bool,
    waiting: Vec<Change>,
    /// Its first read came back (or none was needed: it hasn't tipped).
    answered: bool,
    /// Why its last read failed, and how many have in a row.
    failed: Option<String>,
    fails: u32,
    /// Its past plays are printed (or there were none): what comes is news.
    shown: bool,
    /// The plays on screen, as printed.
    printed: HashMap<i64, Play>,
    /// The first place in the game that was printed: what changes before it was never shown.
    from: i64,
    over: bool,
    /// Hours past its tip and not begun: put off, so nothing waits for it.
    off: bool,
}

impl Followed {
    fn new(game: Game) -> Self {
        Followed {
            answered: game.status == "scheduled",
            game,
            ..Default::default()
        }
    }
}

/// What an event leads to: lines to print, and games to read.
#[derive(Debug, Default, PartialEq)]
struct News {
    lines: Vec<Line>,
    read: Vec<usize>,
    /// Games to read once more in this many ms: their last read failed.
    again: Vec<(usize, u32)>,
}

struct Feed {
    games: Vec<Followed>,
    /// Tonight's games that are over, when they aren't read.
    finals: Vec<Game>,
    keep: Keep,
    /// One game, named; else tonight's.
    one: bool,
    past: usize,
    /// A stream is held; without one the feed ends with what was read.
    follow: bool,
    /// The first reads were asked for.
    asked: bool,
    /// The past plays are printed: from here on each new one is.
    opened: bool,
    lost: bool,
    /// Why the stream ended by itself, until it is said (after the past plays).
    ended: Option<String>,
}

impl Feed {
    /// Whether there is nothing more to wait for.
    fn done(&self) -> bool {
        self.opened && (!self.follow || self.games.iter().all(|g| g.over || g.off))
    }

    /// Asks for a game's plays, or for them once more after the read that is out.
    fn ask(&mut self, i: usize, news: &mut News) {
        let g = &mut self.games[i];
        if g.over {
            return;
        }
        if g.reading {
            g.again = true;
        } else {
            g.reading = true;
            news.read.push(i);
        }
    }

    /// Asks for every game that has tipped; with `all`, for the others too (the stream was away,
    /// so one may have).
    fn ask_all(&mut self, all: bool, news: &mut News) {
        self.asked = true;
        for i in 0..self.games.len() {
            if all || !self.games[i].answered || self.games[i].held.rev > 0 {
                self.ask(i, news);
            }
        }
    }

    /// The first reads, for a feed that holds no stream.
    fn start(&mut self) -> News {
        let mut news = News::default();
        self.ask_all(false, &mut news);
        self.open(&mut news);
        self.put_off(&mut news);
        news
    }

    fn event(&mut self, e: &Value) -> News {
        let mut news = News::default();
        let game = |k: &str| {
            let id = e[k].as_str()?;
            self.games
                .iter()
                .position(|g| g.game.game_id.as_deref() == Some(id))
        };
        match e["event"].as_str().unwrap_or("") {
            "_up" => {
                self.lost = false;
                self.ask_all(self.asked, &mut news);
            }
            "_lost" => {
                self.lost = true;
                if !self.asked {
                    self.ask_all(false, &mut news);
                }
            }
            "_late" if !self.asked => self.ask_all(false, &mut news),
            "_ended" => {
                self.follow = false;
                if !self.asked {
                    self.ask_all(false, &mut news);
                }
                let why = e["message"].as_str().unwrap_or("the stream ended");
                self.ended = Some(why.to_string());
            }
            "_read" => {
                if let Some(i) = game("game") {
                    let read = serde_json::from_value(e["data"].clone()).unwrap_or_default();
                    self.read(i, read, &mut news);
                }
            }
            "_unread" => {
                if let Some(i) = game("game") {
                    let why = e["message"].as_str().unwrap_or("no answer").to_string();
                    self.unread(i, why, &mut news);
                }
            }
            "_again" => {
                if let Some(i) = game("game") {
                    self.ask(i, &mut news);
                }
            }
            "plays" => {
                if let Ok(change) = serde_json::from_value::<Change>(e["data"].clone()) {
                    let at = self
                        .games
                        .iter()
                        .position(|g| g.game.game_id.as_ref() == Some(&change.game_id));
                    if let Some(i) = at {
                        self.change(i, change, &mut news);
                    }
                }
            }
            _ => {}
        }
        self.open(&mut news);
        self.put_off(&mut news);
        if let Some(why) = self.ended.take_if(|_| self.opened) {
            news.lines.push(Line::Said(format!(
                "{why}: run it again for what comes next"
            )));
        }
        news
    }

    /// A pushed change. While a read is out it waits: the read may hold it already.
    fn change(&mut self, i: usize, change: Change, news: &mut News) {
        let g = &mut self.games[i];
        if g.reading {
            return g.waiting.push(change);
        }
        match lay(&g.held, &change) {
            Laid::Held => {}
            Laid::Next(plays) => self.take(i, plays, news),
            Laid::Missed => {
                g.waiting.push(change);
                self.ask(i, news);
            }
        }
    }

    /// A read came back, with the changes that waited for it. One it still can't take was missed
    /// again: the next change asks once more, so a read behind the pushes is never asked in a loop.
    fn read(&mut self, i: usize, read: Plays, news: &mut News) {
        let g = &mut self.games[i];
        g.reading = false;
        g.answered = true;
        g.failed = None;
        g.fails = 0;
        let waited = std::mem::take(&mut g.waiting);
        let again = std::mem::take(&mut g.again);
        // The first is taken even at rev 0: a game nobody has read plays of yet.
        let mut next = if read.rev >= g.held.rev {
            read
        } else {
            g.held.clone()
        };
        for change in &waited {
            if let Laid::Next(plays) = lay(&next, change) {
                next = plays;
            }
        }
        self.take(i, next, news);
        if again {
            self.ask(i, news);
        }
    }

    /// A read failed. The changes that waited for it may still follow on what is held; whether they
    /// do or not something may be missing, so it is read again, a few times and ever later. After
    /// those the stream's next return asks.
    fn unread(&mut self, i: usize, why: String, news: &mut News) {
        let g = &mut self.games[i];
        g.reading = false;
        g.again = false;
        g.answered = true;
        g.failed = Some(why);
        g.fails += 1;
        let fails = g.fails;
        for change in std::mem::take(&mut g.waiting) {
            if let Laid::Next(plays) = lay(&self.games[i].held, &change) {
                self.take(i, plays, news);
            }
        }
        if self.follow && !self.games[i].over && fails <= RETRIES {
            news.again.push((i, RETRY_MS << (fails - 1)));
        }
    }

    /// Stops waiting for the games that should have begun hours ago: put off, or called off.
    fn put_off(&mut self, news: &mut News) {
        if !self.opened || !self.follow {
            return;
        }
        for g in self.games.iter_mut().filter(|g| to_tip(g) && !g.over) {
            let tip = g.game.start_time_et.as_deref();
            let tip = tip.and_then(|t| epoch_seconds(&eastern(&g.game.game_date, t)?));
            if tip.is_some_and(|t| now() > t + PUT_OFF_S) {
                g.off = true;
                news.lines.push(Line::Said(format!(
                    "{} hasn't begun, hours after its time: not waiting for it",
                    g.game.name()
                )));
            }
        }
    }

    /// The plays held now. Once the past is printed, what they change is news.
    fn take(&mut self, i: usize, next: Plays, news: &mut News) {
        let g = &mut self.games[i];
        let was = std::mem::replace(&mut g.held, next);
        if g.held.rev > 0 {
            g.off = false;
        }
        if !self.opened {
            return;
        }
        if !g.shown && g.held.rev > 0 {
            // Its first read failed: this is its past, not news.
            return self.show(i, news);
        }
        let known: HashMap<i64, &Play> = was.plays.iter().map(|p| (p.play_id, p)).collect();
        let now: HashSet<i64> = g.held.plays.iter().map(|p| p.play_id).collect();
        let mut gone: Vec<Play> = g
            .printed
            .values()
            .filter(|p| !now.contains(&p.play_id))
            .cloned()
            .collect();
        gone.sort_by_key(|p| p.position);
        for play in gone {
            g.printed.remove(&play.play_id);
            news.lines.push(Line::Gone { game: i, play });
        }
        let mut fresh: Vec<(Play, bool)> = vec![];
        for p in &g.held.plays {
            let takes = self.keep.takes(p);
            let on_screen = g.printed.get(&p.play_id);
            let corrected =
                on_screen.is_some_and(|before| p.corrects(before) || self.keep.credits(before, p));
            // Known and not on screen: older than what was printed, or not a play to print until
            // the league changed it, which makes it a new one here.
            let new = takes
                && on_screen.is_none()
                && known
                    .get(&p.play_id)
                    .is_none_or(|before| p.position >= g.from && !self.keep.takes(before));
            if corrected || new {
                fresh.push((p.clone(), corrected));
            }
        }
        for (p, _) in &fresh {
            g.printed.insert(p.play_id, p.clone());
        }
        news.lines.extend(lines_of(i, false, fresh));
        if g.held.r#final && !g.over {
            g.over = true;
            news.lines.push(Line::Final(i));
        }
    }

    /// Prints the past once every game has answered: they are read side by side, and printed in
    /// their own order.
    fn open(&mut self, news: &mut News) {
        if self.opened || !self.games.iter().all(|g| g.answered) {
            return;
        }
        self.opened = true;
        if !self.finals.is_empty() {
            news.lines.push(Line::Finals);
        }
        let before = news.lines.len();
        for i in 0..self.games.len() {
            self.show(i, news);
        }
        let mut shown = news.lines[before..].iter();
        if !self.one && !self.follow && shown.all(|l| matches!(l, Line::Final(_))) {
            news.lines
                .push(Line::Said(format!("{} in these games", self.keep.none())));
        }
        if !self.one && self.games.iter().any(to_tip) {
            news.lines.push(Line::ToTip);
        }
    }

    /// Prints a game's past plays: the last few, under its head.
    fn show(&mut self, i: usize, news: &mut News) {
        let g = &mut self.games[i];
        let kept = g.held.plays.iter().filter(|p| self.keep.takes(p));
        let mut lines = lines_of(i, true, kept.map(|p| (p.clone(), false)).collect());
        lines.drain(..lines.len().saturating_sub(self.past));
        let shown: Vec<&Play> = lines
            .iter()
            .flat_map(|l| match l {
                Line::Play { play, .. } => vec![play],
                Line::Subs { plays, .. } => plays.iter().collect(),
                _ => vec![],
            })
            .collect();
        let last = g.held.plays.last().map_or(0, |p| p.position + 1);
        g.from = shown.iter().map(|p| p.position).min().unwrap_or(last);
        g.printed = shown.into_iter().map(|p| (p.play_id, p.clone())).collect();
        let failed = g.failed.clone().filter(|_| g.held.rev == 0);
        g.shown = failed.is_none();
        let nothing = lines.is_empty();
        if self.one || !nothing {
            news.lines.push(Line::Head(i));
        }
        news.lines.extend(lines);
        // A game the night's list has as over is, whatever its plays say, or none can be read.
        let over = g.held.r#final || g.game.status == "final";
        if let Some(why) = failed {
            news.lines.push(Line::Failed(format!(
                "{}'s plays can't be read: {why}",
                g.game.name()
            )));
        } else if g.game.status != "scheduled" && g.held.rev == 0 && self.one {
            news.lines.push(Line::Said(
                if self.follow {
                    "no plays yet"
                } else {
                    "no plays are kept of this game"
                }
                .into(),
            ));
        } else if nothing && g.held.rev > 0 && self.one && self.past > 0 {
            let when = if over { "in this game" } else { "yet" };
            let none = self.keep.none();
            news.lines.push(Line::Said(format!("{none} {when}")));
        }
        if over && !g.over {
            g.over = true;
            news.lines.push(Line::Final(i));
        }
    }
}

/// The time, in seconds since 1970.
#[cfg(not(test))]
pub(super) fn now() -> i64 {
    #[cfg(target_arch = "wasm32")]
    let ms = js_sys::Date::now();
    #[cfg(not(target_arch = "wasm32"))]
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    (ms / 1000.0) as i64
}

#[cfg(test)]
pub(super) use tests::now;

fn to_tip(g: &Followed) -> bool {
    g.game.status == "scheduled" && g.held.rev == 0 && !g.off
}

/// Plays (and whether each is a correction) one to a line, with a side's substitutions in a row on
/// one line, however the league orders the two sides'. Two times out are two lines: between them are
/// the plays that aren't printed.
pub(super) fn lines_of(game: usize, headed: bool, plays: Vec<(Play, bool)>) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    // Where the lines of the substitutions in a row begin.
    let mut run: Option<usize> = None;
    for (play, corrected) in plays {
        if play.kind != "substitution" || corrected {
            run = None;
            out.push(Line::Play {
                game,
                play,
                corrected,
                headed,
            });
            continue;
        }
        let from = *run.get_or_insert(out.len());
        let same = out[from..].iter_mut().find_map(|l| match l {
            Line::Subs { plays: held, .. }
                if (&held[0].team, held[0].period, &held[0].clock)
                    == (&play.team, play.period, &play.clock) =>
            {
                Some(held)
            }
            _ => None,
        });
        match same {
            Some(held) => held.push(play),
            None => out.push(Line::Subs {
                game,
                plays: vec![play],
                headed,
            }),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// What it prints
// ---------------------------------------------------------------------------

/// "Q3", "OT", "2OT".
pub(super) fn period_name(n: i64) -> String {
    match n {
        ..=4 => format!("Q{n}"),
        5 => "OT".into(),
        _ => format!("{}OT", n - 4),
    }
}

/// "PT07M23.00S" as 7 minutes and 23 seconds.
pub(super) fn clock_of(iso: &str) -> Option<(u32, u32)> {
    let (m, s) = iso.strip_prefix("PT")?.strip_suffix('S')?.split_once('M')?;
    Some((m.parse().ok()?, s.split('.').next()?.parse().ok()?))
}

/// "PT07M23.00S" as "7:23"; anything else as given.
pub(super) fn clock_text(iso: &str) -> String {
    match clock_of(iso) {
        Some((m, s)) => format!("{m}:{s:02}"),
        None => iso.into(),
    }
}

/// The day of the month of a month's `nth` Sunday.
fn sunday(year: i64, month: i64, nth: i64) -> i64 {
    // Sakamoto's day of the week of the month's first (0 is Sunday).
    let shift = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4][(month - 1) as usize];
    let y = if month < 3 { year - 1 } else { year };
    let first = (y + y / 4 - y / 100 + y / 400 + shift + 1) % 7;
    1 + (7 - first) % 7 + 7 * (nth - 1)
}

/// An Eastern tip ("19:30") on its date as an instant, for the viewer's clock.
fn eastern(date: &str, hhmm: &str) -> Option<String> {
    let mut parts = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    let summer = match m {
        4..=10 => true,
        3 => d >= sunday(y, 3, 2),
        11 => d < sunday(y, 11, 1),
        _ => false,
    };
    Some(format!(
        "{date}T{hhmm}:00{}",
        if summer { "-04:00" } else { "-05:00" }
    ))
}

/// "2026-12-20" as "Dec 20".
pub(super) fn day_text(date: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = date.split('-').skip(1).map(|x| x.parse::<usize>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(m @ 1..=12), Some(d)) => format!("{} {d}", MONTHS[m - 1]),
        _ => date.into(),
    }
}

/// How the lines are laid out: the screen, the app's address for links, the viewer's clock.
#[derive(Clone)]
pub(super) struct Look {
    pub(super) cols: u16,
    pub(super) origin: String,
    pub(super) clock: Clock,
}

impl Look {
    /// As the screen and the viewer's clock are now.
    pub(super) fn now(cx: &Cx) -> Look {
        cx.st(|s| Look {
            cols: s.cols,
            origin: s.origin.clone(),
            clock: Clock {
                offset_min: s.tz_offset,
                name: s.tz_name.clone(),
            },
        })
    }

    /// "7:30 PM ET"
    pub(super) fn tip(&self, g: &Game) -> Option<String> {
        let at = eastern(&g.game_date, g.start_time_et.as_deref()?)?;
        let when = self.clock.weekday_time(&at);
        when.split_once(' ').map(|(_, t)| t.to_string())
    }

    fn name(&self, p: &Play, people: &People) -> Option<Seg> {
        let name = p.player.clone()?;
        let mark = p.player_id.and_then(|id| people.get(&id));
        let style = match mark.map(|m| m.side) {
            Some(Side::Asked | Side::Yours) => tone::acc().patch(tone::bold()),
            Some(Side::Theirs) => tone::bold(),
            None => tone::plain(),
        };
        let link = p
            .player_id
            .map(|id| app_link(&self.origin, &format!("/scout?p={id}")));
        Some(whole(Seg::new(name, style).linked(link)))
    }

    /// The columns before the words: whose side it is on (a matchup's plays), when, whose ball,
    /// and in a game on its own the score, where it moved.
    fn lead(&self, p: &Play, feed: &Feed, quiet: bool) -> Vec<Seg> {
        let when = format!(
            "  {:<3} {:>5}  ",
            period_name(p.period),
            clock_text(&p.clock)
        );
        let mut segs = vec![dim(when)];
        if feed.keep.matchup() {
            let on = |side: Side| {
                feed.keep
                    .people
                    .iter()
                    .any(|(id, m)| m.side == side && p.has(*id))
            };
            segs.push(match (on(Side::Yours), on(Side::Theirs)) {
                (true, true) => mid("both    "),
                (true, false) => acc("yours   "),
                (false, true) => warn("theirs  "),
                // A correction took them out of it.
                (false, false) => dim("        "),
            });
            return segs;
        }
        let team = format!("{:<5}", p.team.as_deref().unwrap_or(""));
        segs.push(if quiet { dim(team) } else { mid(team) });
        if feed.one {
            let score = if p.points > 0 {
                format!("{}–{}", p.away_score, p.home_score)
            } else {
                String::new()
            };
            segs.push(bold(format!("{score:<7}  ")));
        }
        segs
    }

    /// What follows the words where several games are told together: the game, and its score where
    /// it moved.
    fn tail(&self, p: &Play, feed: &Feed, game: usize, headed: bool) -> Vec<Seg> {
        if feed.one {
            return vec![];
        }
        let g = &feed.games[game].game;
        match (p.points > 0, headed) {
            (true, true) => vec![
                dim(" · "),
                plain(format!("{}–{}", p.away_score, p.home_score)),
            ],
            (true, false) => vec![
                dim(" · "),
                whole(plain(format!(
                    "{} {} {} {}",
                    g.away_team, p.away_score, g.home_team, p.home_score
                ))),
            ],
            (false, true) => vec![],
            (false, false) => vec![dim(" · "), whole(dim(g.name()))],
        }
    }

    /// The words of a play: who, what, and what goes beside it.
    pub(super) fn words(&self, p: &Play, people: &People) -> Vec<Seg> {
        let mut segs = vec![];
        if let Some(name) = self.name(p, people) {
            segs.extend([name, plain(" ")]);
        }
        let quiet = matches!(p.kind.as_str(), "period" | "timeout" | "substitution");
        segs.push(if p.points > 0 {
            plain(p.words.clone())
        } else if quiet {
            dim(p.words.clone())
        } else {
            mid(p.words.clone())
        });
        if let Some(n) = p.note.as_deref().filter(|n| !n.is_empty()) {
            segs.push(dim(" · "));
            // The assister (or the fouled) stands out where he is the reason the play is here.
            let others: Vec<(String, Side)> = p
                .players
                .iter()
                .filter(|id| p.player_id != Some(**id))
                .filter_map(|id| people.get(id))
                .map(|m| (surname(&m.name), m.side))
                .collect();
            let words: Vec<&str> = n.split(' ').collect();
            let named = |w: &str| {
                let bare = fold(w.trim_matches(|c: char| !c.is_alphanumeric()));
                others
                    .iter()
                    .find(|(s, _)| *s == bare)
                    .map(|(_, side)| *side)
            };
            for (i, w) in words.iter().enumerate() {
                if i > 0 {
                    segs.push(dim(" "));
                }
                // "S." goes with the "Castle" after it.
                let initial = w.len() <= 3 && w.ends_with('.');
                let next = words.get(i + 1).filter(|_| initial);
                match named(w).or_else(|| next.and_then(|n| named(n))) {
                    Some(Side::Theirs) => segs.push(bold(*w)),
                    Some(_) => segs.push(acc(*w)),
                    None => segs.push(dim(*w)),
                }
            }
        }
        segs
    }

    /// A side's substitutions in a row: "in S. Castle · out D. Fox".
    pub(super) fn subs(&self, plays: &[Play], people: &People) -> Vec<Seg> {
        let mut body = vec![];
        for (way, out) in [("in ", false), ("out ", true)] {
            let who: Vec<&Play> = plays
                .iter()
                .filter(|p| p.words.ends_with("out") == out)
                .collect();
            if who.is_empty() {
                continue;
            }
            if !body.is_empty() {
                body.push(dim(" · "));
            }
            body.push(dim(way));
            for (i, p) in who.into_iter().enumerate() {
                if i > 0 {
                    body.push(dim(", "));
                }
                if let Some(mut n) = self.name(p, people) {
                    if n.style == tone::plain() {
                        n.style = tone::dim();
                    }
                    body.push(n);
                }
            }
        }
        body
    }

    fn line(&self, line: &Line, feed: &Feed) -> Doc {
        match line {
            Line::Head(i) => {
                let g = &feed.games[*i];
                let mut segs = vec![plain("  "), bold(g.game.name())];
                let at = g.held.plays.last();
                if let Some(p) = at.filter(|_| !g.held.r#final) {
                    segs.push(dim(format!(
                        " · {} {} · ",
                        period_name(p.period),
                        clock_text(&p.clock)
                    )));
                    segs.push(plain(format!("{}–{}", p.away_score, p.home_score)));
                } else if to_tip(g) {
                    let tip = self.tip(&g.game).unwrap_or_else(|| "later".into());
                    segs.push(dim(format!(" · tips {tip}")));
                } else if feed.one && !feed.follow {
                    segs.push(dim(format!(" · {}", day_text(&g.game.game_date))));
                }
                vec![Block::Line(segs)]
            }
            Line::Play {
                game,
                play,
                corrected,
                headed,
            } => {
                let mut body = vec![];
                if *corrected {
                    body.push(warn("corrected: "));
                }
                body.extend(self.words(play, &feed.keep.people));
                body.extend(self.tail(play, feed, *game, *headed));
                let quiet = matches!(play.kind.as_str(), "period" | "timeout");
                hang(self.lead(play, feed, quiet), body, self.cols)
            }
            Line::Subs {
                game,
                plays,
                headed,
            } => {
                let mut body = self.subs(plays, &feed.keep.people);
                body.extend(self.tail(&plays[0], feed, *game, *headed));
                hang(self.lead(&plays[0], feed, true), body, self.cols)
            }
            Line::Gone { game, play } => {
                let what = match &play.player {
                    Some(who) => format!("{who} {}", play.words),
                    None => play.words.clone(),
                };
                // Its points went with it, so no score stands beside it.
                let gone = Play {
                    points: 0,
                    ..play.clone()
                };
                let mut body = vec![down("taken back: "), dim(what)];
                body.extend(self.tail(&gone, feed, *game, false));
                hang(self.lead(&gone, feed, true), body, self.cols)
            }
            Line::Final(i) => {
                let g = &feed.games[*i];
                let (away, home) = match g.held.plays.last() {
                    Some(p) => (p.away_score, p.home_score),
                    None => (
                        g.game.away_score.unwrap_or(0),
                        g.game.home_score.unwrap_or(0),
                    ),
                };
                let mut segs = vec![plain("  "), bold("Final"), dim("  ")];
                segs.extend(result(&g.game, away, home));
                vec![Block::Line(segs)]
            }
            Line::Finals => {
                let mut body = vec![];
                for g in &feed.finals {
                    if !body.is_empty() {
                        body.push(dim(" · "));
                    }
                    let (away, home) = (g.away_score.unwrap_or(0), g.home_score.unwrap_or(0));
                    body.extend(result(g, away, home).into_iter().map(whole));
                }
                hang(vec![plain("  "), bold("Final"), dim("  ")], body, self.cols)
            }
            Line::ToTip => {
                let mut body = vec![];
                for g in feed.games.iter().filter(|g| to_tip(g)) {
                    if !body.is_empty() {
                        body.push(dim(" · "));
                    }
                    body.push(whole(dim(match self.tip(&g.game) {
                        Some(t) => format!("{} {t}", g.game.name()),
                        None => g.game.name(),
                    })));
                }
                hang(vec![plain("  "), mid("To tip"), dim("  ")], body, self.cols)
            }
            Line::Said(text) => hang(vec![plain("  ")], vec![dim(text.clone())], self.cols),
            Line::Failed(text) => vec![err("plays", text.clone())],
        }
    }

    /// A line as a pipe works on it: one row, however long, whose words wrap once it is printed.
    fn row(&self, line: &Line, feed: &Feed) -> Doc {
        let whole = Look {
            cols: u16::MAX,
            origin: self.origin.clone(),
            clock: self.clock.clone(),
        };
        let row = |b: Block| match b {
            Block::Line(segs) => Block::Para { segs, indent: 2 },
            b => b,
        };
        whole.line(line, feed).into_iter().map(row).collect()
    }

    /// The line under the plays while they are followed: where it stands, and how to stop.
    fn status(&self, feed: &Feed) -> Doc {
        let on = feed
            .games
            .iter()
            .filter(|g| g.held.rev > 0 && !g.over)
            .count();
        let tip = feed.games.iter().filter(|g| to_tip(g)).count();
        let waiting = |text: String| vec![Block::Line(vec![live("  ◌ "), dim(text)])];
        if !feed.opened {
            return waiting(match feed.games.as_slice() {
                [g] => format!("reading {}…", g.game.name()),
                all => format!("reading {} games…", all.len()),
            });
        }
        if feed.lost {
            return waiting("the stream dropped: reconnecting · ⌃C stops".into());
        }
        if on == 0 {
            return waiting("the plays come as they happen · ⌃C stops".into());
        }
        let mut segs = vec![live("  ● ")];
        match feed.games.as_slice() {
            [g] if feed.one => {
                if let Some(p) = g.held.plays.last() {
                    segs.push(plain(format!(
                        "{} {}",
                        period_name(p.period),
                        clock_text(&p.clock)
                    )));
                    segs.push(dim(" · "));
                    segs.extend(result(&g.game, p.away_score, p.home_score));
                }
            }
            _ => {
                let games = if on == 1 { "game" } else { "games" };
                segs.push(plain(format!("{on} {games} on")));
                if tip > 0 {
                    segs.push(dim(format!(" · {tip} to tip")));
                }
            }
        }
        if !feed.keep.kinds.is_empty() {
            segs.push(dim(format!(" · {}", said(&feed.keep.kinds, "and"))));
        }
        segs.push(dim(" · ⌃C stops"));
        vec![Block::Line(segs)]
    }
}

/// "SAS 118 DAL 112", the side in front in bold.
pub(super) fn result(g: &Game, away: i64, home: i64) -> Vec<Seg> {
    let side = |team: &str, score: i64, ahead: bool| {
        let text = format!("{team} {score}");
        if ahead {
            bold(text)
        } else {
            plain(text)
        }
    };
    vec![
        side(&g.away_team, away, away > home),
        plain(" "),
        side(&g.home_team, home, home > away),
    ]
}

/// The word of a full name the league's notes keep ("Jaime Jaquez Jr." is "jaquez"), folded.
fn surname(full: &str) -> String {
    let words: Vec<String> = full
        .split_whitespace()
        .map(|w| fold(w.trim_matches(|c: char| !c.is_alphanumeric())))
        .collect();
    let mut name = words.as_slice();
    while name.len() > 2
        && matches!(
            name[name.len() - 1].as_str(),
            "jr" | "sr" | "ii" | "iii" | "iv"
        )
    {
        name = &name[..name.len() - 1];
    }
    name.last().cloned().unwrap_or_default()
}

/// Stands for a space where [`hang`] may not start a new row.
pub(super) const KEPT: char = '\u{a0}';

/// A name or a score, which stays on one row.
fn whole(seg: Seg) -> Seg {
    Seg {
        text: seg.text.replace(' ', &KEPT.to_string()),
        ..seg
    }
}

/// A row that starts with fixed columns: the words after them wrap under themselves, or on a
/// narrow screen from the fourth cell.
pub(super) fn hang(lead: Vec<Seg>, body: Vec<Seg>, cols: u16) -> Doc {
    // The words, each with the space before it. One set in several styles is still one word.
    let mut words: Vec<(Option<Seg>, Vec<Seg>)> = vec![];
    let mut gap: Option<Seg> = None;
    for seg in body {
        for (i, part) in seg.text.split(' ').enumerate() {
            if i > 0 {
                gap = Some(Seg {
                    text: " ".into(),
                    ..seg.clone()
                });
            }
            if part.is_empty() {
                continue;
            }
            let piece = Seg {
                text: part.replace(KEPT, " "),
                ..seg.clone()
            };
            match words.last_mut() {
                Some((_, pieces)) if gap.is_none() => pieces.push(piece),
                _ => words.push((gap.take(), vec![piece])),
            }
        }
    }
    let cols = cols as usize;
    let mut x: usize = lead.iter().map(Seg::width).sum();
    let under = if x + 24 <= cols { x } else { 4 };
    let mut rows: Vec<Vec<Seg>> = vec![];
    let mut row = lead;
    for (i, (gap, pieces)) in words.into_iter().enumerate() {
        let w: usize = pieces.iter().map(Seg::width).sum();
        if let Some(gap) = gap.filter(|_| i > 0) {
            if x + 1 + w > cols {
                rows.push(std::mem::replace(&mut row, vec![plain(" ".repeat(under))]));
                x = under;
            } else {
                row.push(gap);
                x += 1;
            }
        }
        row.extend(pieces);
        x += w;
    }
    rows.push(row);
    rows.into_iter().map(Block::Line).collect()
}

/// `help plays`: what follows its line.
pub(crate) fn help_doc() -> Doc {
    let mut doc: Doc = vec![];
    let mut t = super::print::Table::plain();
    for (flag, about) in FLAGS {
        t = t.row(vec![vec![mid(flag)], vec![dim(about)]]);
    }
    doc.push(Block::Table(t));
    let kinds = format!(
        "words after that keep only those kinds of play: {}",
        said(&Kind::ALL, "and")
    );
    for line in [
        "plays spurs or plays sas@dal follows a game: tonight's, else the latest",
        "plays wembanyama follows one player's plays, plays wembanyama, castle two players'",
        "in a team's folder, plays follows your matchup: the plays with your players or theirs in them, from every game tonight",
        "anywhere else it is every game tonight, the scoring plays · ⌃C stops",
        &kinds,
        "plays spurs rebounds is the Spurs' own; in a team's folder, plays steals blocks is your matchup's",
        "plays spurs | grep dunk searches the whole game, and goes on with it",
    ] {
        doc.push(Block::Para {
            segs: vec![dim(line)],
            indent: 2,
        });
    }
    doc
}

// ---------------------------------------------------------------------------
// Tab
// ---------------------------------------------------------------------------

/// Whose names begin what is typed (`q`, folded): the matchup's players, all of them until something
/// is, and the NBA's teams.
pub(super) fn names<'a>(
    c: &'a CompleteIn,
    q: &'a str,
) -> (
    impl Iterator<Item = Candidate> + 'a,
    impl Iterator<Item = Candidate> + 'a,
) {
    let mine: Vec<ShellPlayer>;
    let players: Vec<Candidate> = if q.trim().is_empty() {
        let of_matchup = |p: &&ShellPlayer| matches!(p.r#where, Where::Roster | Where::Opp);
        mine = c.players.iter().filter(of_matchup).cloned().collect();
        all_players(&mine)
    } else {
        tab_players(c.players, q)
    }
    .into_iter()
    .map(player)
    .collect();
    let begins = move |t: &&Team| {
        let names = [t.code, t.city, t.nick];
        names.iter().any(|n| fold(n).starts_with(q))
    };
    let teams = TEAMS.iter().filter(begins).map(|t| Candidate {
        value: t.nick.into(),
        label: t.nick.into(),
        note: Some(format!("{} · {}", t.city, t.code)),
    });
    (players.into_iter(), teams)
}

/// A player as Tab offers him.
pub(super) fn player(p: &ShellPlayer) -> Candidate {
    Candidate {
        value: p.name.clone(),
        label: p.name.clone(),
        note: Some(player_note(p)),
    }
}

/// Where the name at the caret's word starts: after the last flag (and the number `-n` takes), kind
/// of play or comma. None while `-n` waits for its number.
pub(super) fn name_start(line: &str, arg: usize, word: usize) -> Option<usize> {
    let mut from = arg;
    let mut at = arg;
    let mut number = false;
    for w in line[arg..word].split_inclusive(' ') {
        let end = at + w.len();
        let w = w.trim();
        if w.starts_with('-')
            || (number && !w.is_empty())
            || Kind::of(w).is_some()
            || w.ends_with(',')
        {
            from = end;
        }
        number = w == "-n";
        at = end;
    }
    (!number).then_some(from)
}

/// What Tab offers after `plays`: the matchup's players and the NBA's teams, the kinds of play once
/// a name stands, and the flags once `-` is typed. `arg` is where the words after the command
/// start, `word` the one at the caret.
pub(super) fn complete(c: &CompleteIn, arg: usize, word: usize) -> Option<Completion> {
    let listed = |start: usize, candidates: Vec<Candidate>| {
        (!candidates.is_empty()).then_some(Completion { start, candidates })
    };
    let typed = &c.line[word..];
    if typed.starts_with('-') {
        let flags = FLAGS
            .iter()
            .filter(|(f, _)| f.starts_with(typed) && *f != typed)
            .map(|(f, about)| Candidate {
                value: format!("{f} "),
                label: (*f).into(),
                note: Some((*about).into()),
            });
        return listed(word, flags.collect());
    }
    let from = name_start(c.line, arg, word)?;
    let kinds: Vec<Kind> = c.line[arg..word].split(' ').filter_map(Kind::of).collect();
    let start = fold(typed);
    let kinds = Kind::ALL
        .into_iter()
        .filter(|k| !kinds.contains(k) && k.word().starts_with(&start) && k.word() != start)
        .map(|k| Candidate {
            value: format!("{} ", k.word()),
            label: k.word().into(),
            note: Some(k.about().into()),
        });
    // A name that stands on its own is followed by what to see of it.
    let before = c.line[from..word].trim().trim_matches(['"', '\'']);
    let whole = |p: &ShellPlayer| fold(&p.name) == fold(before);
    if !before.is_empty()
        && (team_of(before).is_some() || pair_of(before).is_some() || c.players.iter().any(whole))
    {
        return listed(word, kinds.collect());
    }
    let q = fold(c.line[from..].trim_start_matches(['"', '\'']));
    let (players, teams) = names(c, &q);
    // With nothing typed, your matchup's players come first; a word typed is a team's or a kind of
    // play's before it is letters inside a name.
    let all: Vec<Candidate> = if q.is_empty() {
        players.chain(teams).take(PICK_MAX).collect()
    } else if before.is_empty() {
        teams.chain(kinds).chain(players).take(PICK_MAX).collect()
    } else {
        teams.chain(players).take(PICK_MAX).collect()
    };
    listed(from, all)
}

// ---------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------

/// The games of a night; None is tonight's, by the NBA's day.
pub(super) async fn night(cx: &Cx, date: Option<&str>) -> Result<Night, String> {
    let read: Result<Option<Night>, Failure> = cx.get("games", json!({ "date": date })).await;
    read.map(Option::unwrap_or_default).map_err(|f| f.message)
}

/// A team's game tonight, else the last it played; with `against`, the one between the two.
pub(super) async fn game_for(
    cx: &Cx,
    tonight: &Night,
    team: &Team,
    against: Option<&Team>,
) -> Result<(Game, bool), String> {
    let fits = |g: &Game| g.has(team.code) && against.is_none_or(|o| g.has(o.code));
    if let Some(g) = tonight.games.iter().find(|g| fits(g)) {
        return Ok((g.clone(), true));
    }
    let season: Option<Season> = cx
        .get("team_games", json!({ "team": team.code }))
        .await
        .map_err(|f| f.message)?;
    let last = season
        .unwrap_or_default()
        .schedule
        .into_iter()
        .filter(|f| f.status != "scheduled" && f.date < tonight.date)
        .filter(|f| against.is_none_or(|o| f.opponent == o.code))
        .max_by(|a, b| a.date.cmp(&b.date));
    let none = || match against {
        Some(o) => format!(
            "the {} and the {} haven't met this season",
            team.nick, o.nick
        ),
        None => format!("the {} haven't played this season", team.nick),
    };
    let last = last.ok_or_else(none)?;
    let then = night(cx, Some(&last.date)).await?;
    let game = then.games.into_iter().find(|g| fits(g)).ok_or_else(none)?;
    Ok((game, false))
}

/// A name as asked for: whose games to find.
enum Named {
    /// A team's game, or the one between two.
    Game(&'static Team, Option<&'static Team>),
    /// Players, with the teams they are on.
    Players(Vec<(Person, i64, &'static Team)>),
}

/// Who the names are; None once why not is printed.
async fn who(cx: &Cx, names: &[String]) -> Option<Named> {
    let fail = |why: String| {
        cx.print(vec![err("plays", why)]);
        None
    };
    let game = |name: &str| {
        let one = team_of(name).map(|t| (t, None));
        one.or_else(|| pair_of(name).map(|(a, b)| (a, Some(b))))
    };
    if let [name] = names {
        if let Some((team, against)) = game(name) {
            return Some(Named::Game(team, against));
        }
    }
    let mut players = vec![];
    for name in names {
        if game(name).is_some() {
            return fail(format!(
                "{name} is a team: commas are for players, and plays sas@dal is a game's two sides"
            ));
        }
        let him = name_player(cx, "plays", name).await?;
        let Some(team) = him.team.as_deref().and_then(team_of) else {
            return fail(format!("{} is on no NBA team", him.name));
        };
        let Some(id) = him.nba_id else {
            return fail(format!("{} has no NBA id to find his plays by", him.name));
        };
        let person = Person {
            name: him.name,
            side: Side::Asked,
        };
        players.push((person, id, team));
    }
    Some(Named::Players(players))
}

/// The games asked for and which of their plays to print; None once why not is printed.
async fn pick(cx: &Cx, ask: &Ask) -> Option<Feed> {
    let fail = |why: String| {
        cx.land(vec![err("plays", why)]);
        None
    };
    let feed = |games: Vec<Game>, keep: Keep, one: bool, tonight: bool| Feed {
        follow: !ask.once && tonight && games.iter().any(|g| g.status != "final"),
        games: games.into_iter().map(Followed::new).collect(),
        finals: vec![],
        keep,
        one,
        past: ask.past.unwrap_or(if one { PAST_ONE } else { PAST_EACH }),
        asked: false,
        opened: false,
        lost: false,
        ended: None,
    };
    let mut keep = Keep {
        kinds: ask.kinds.clone(),
        ..Default::default()
    };
    if ask.scoring && !keep.kinds.contains(&Kind::Scoring) {
        keep.kinds.insert(0, Kind::Scoring);
    }
    if !ask.names.is_empty() {
        let named = who(cx, &ask.names).await?;
        cx.live(vec![note(match &named {
            Named::Game(a, Some(b)) => format!("finding {} v {}…", a.code, b.code),
            Named::Game(a, None) => format!("finding {}'s game…", a.code),
            Named::Players(all) => match all.as_slice() {
                [(_, _, team)] => format!("finding {}'s game…", team.code),
                _ => "finding their games…".into(),
            },
        })]);
        let tonight = match night(cx, None).await {
            Ok(n) => n,
            Err(why) => return fail(why),
        };
        let teams = match named {
            Named::Game(team, against) => {
                // A team's name is its game; with a kind of play it is whose.
                if against.is_none() && !ask.kinds.is_empty() {
                    keep.team = Some(team.code.into());
                }
                vec![(team, against)]
            }
            Named::Players(players) => {
                keep.theirs_only = !ask.all;
                let mut teams: Vec<(&Team, Option<&Team>)> = vec![];
                for (person, id, team) in players {
                    keep.people.insert(id, person);
                    if !teams.iter().any(|(t, _)| t.code == team.code) {
                        teams.push((team, None));
                    }
                }
                teams
            }
        };
        let mut found: Vec<(Game, bool)> = vec![];
        for (team, against) in teams {
            match game_for(cx, &tonight, team, against).await {
                Ok((g, _)) if found.iter().any(|(f, _)| f.game_id == g.game_id) => {}
                Ok((g, _)) if g.game_id.is_none() => {
                    return fail(format!("{} has no plays yet", g.name()));
                }
                Ok(one) => found.push(one),
                Err(why) => return fail(why),
            }
        }
        // Players of several teams: tonight's games, or when none of them plays the latest of each.
        let on = found.iter().any(|(_, tonight)| *tonight);
        let games: Vec<Game> = found
            .into_iter()
            .filter(|(_, tonight)| *tonight == on)
            .map(|(g, _)| g)
            .collect();
        let one = games.len() == 1;
        return Some(feed(games, keep, one, on));
    }
    if let Some(team) = cx.cwd_team() {
        let week = read_team(cx, &team, "plays").await?;
        keep.theirs_only = true;
        for p in &week.players {
            let side = match p.r#where {
                Where::Roster => Side::Yours,
                Where::Opp => Side::Theirs,
                Where::Fa | Where::Nba => continue,
            };
            if let Some(id) = p.nba_id {
                let name = p.name.clone();
                keep.people.entry(id).or_insert(Person { name, side });
            }
        }
        if keep.people.is_empty() {
            return fail(format!("{} has no players this week", team.name));
        }
    } else if keep.kinds.is_empty() && !ask.all {
        keep.kinds.push(Kind::Scoring);
    }
    cx.live(vec![note("reading tonight's games…")]);
    let tonight = match night(cx, None).await {
        Ok(n) => n,
        Err(why) => return fail(why),
    };
    let games: Vec<Game> = tonight
        .games
        .into_iter()
        .filter(|g| g.game_id.is_some())
        .collect();
    if games.is_empty() {
        cx.land(vec![note("no games tonight")]);
        return None;
    }
    // A game that is over is its score, unless its plays are asked for by number.
    let (finals, games): (Vec<Game>, Vec<Game>) = games
        .into_iter()
        .partition(|g| g.status == "final" && ask.past.is_none());
    Some(Feed {
        finals,
        ..feed(games, keep, false, true)
    })
}

impl Cx {
    /// Hands one more event to the stream's reader, if it still reads.
    pub(super) fn push(&self, stream: u32, event: Value) {
        self.core.update(|st| {
            let Some(q) = st.streams.get_mut(&stream) else {
                return;
            };
            q.events.push_back(event);
            let waker = q.waker.take();
            st.wake.extend(waker);
        });
    }

    /// Runs a call beside the command, its answer an event of the stream.
    pub(super) fn call_into(
        &self,
        stream: u32,
        kind: &'static str,
        args: Value,
        event: impl FnOnce(Result<Value, Failure>) -> Value + 'static,
    ) {
        let call = self.call_fut(kind, args);
        let cx = self.clone();
        self.core.host.spawn(Box::pin(async move {
            let answer = call.await;
            cx.push(stream, event(answer));
        }));
    }
}

pub(crate) async fn run(cx: &Cx, args: &[String]) {
    let mut ask = match parse(args) {
        Ok(a) => a,
        Err(e) => return cx.print(vec![err("plays", e)]),
    };
    // A pipe that waits for the end gets what has happened so far, and one of either kind all of it.
    ask.once |= cx.batch();
    if cx.piped() || cx.st(|s| s.batch) {
        ask.past.get_or_insert(usize::MAX);
    }
    let Some(feed) = pick(cx, &ask).await else {
        return;
    };
    let follow = feed.follow;
    let ids: Vec<Option<String>> = feed.games.iter().map(|g| g.game.game_id.clone()).collect();
    let feed = RefCell::new(feed);
    let done = Rc::new(Cell::new(false));
    let stream = cx.stream();
    let took = |news: News| {
        // Read at each print: the screen may have been resized since the last.
        let look = Look::now(cx);
        for i in news.read {
            let feed = feed.borrow();
            let g = &feed.games[i].game;
            let id = g.game_id.clone();
            cx.call_into(
                stream,
                "game_plays",
                json!({ "date": g.game_date, "gameId": id }),
                move |a| match a {
                    Ok(data) => json!({ "event": "_read", "game": id, "data": data }),
                    Err(f) => json!({ "event": "_unread", "game": id, "message": f.message }),
                },
            );
        }
        for (i, ms) in news.again {
            let id = feed.borrow().games[i].game.game_id.clone();
            cx.call_into(
                stream,
                "sleep",
                json!({ "ms": ms }),
                move |_| json!({ "event": "_again", "game": id }),
            );
        }
        let feed = feed.borrow();
        let piped = cx.piped();
        let mut doc: Doc = vec![];
        for line in &news.lines {
            match line {
                Line::Play { .. } | Line::Subs { .. } | Line::Gone { .. } if piped => {
                    doc.extend(look.row(line, &feed));
                }
                // A pipe works on plays: their headings go, and what is said about them, or that a
                // game it followed has ended, goes past it.
                Line::Head(_) | Line::Finals | Line::ToTip if piped => {}
                Line::Final(_) if piped && !follow => {}
                // Into another program goes nothing that isn't a play.
                Line::Said(_) | Line::Final(_) if piped && cx.st(|s| s.batch) => {}
                _ if piped => {
                    cx.print(std::mem::take(&mut doc));
                    cx.past_pipe().print(look.line(line, &feed));
                }
                _ => doc.extend(look.line(line, &feed)),
            }
        }
        done.set(feed.done());
        cx.live(if feed.done() {
            vec![]
        } else {
            look.status(&feed)
        });
        if !doc.is_empty() {
            cx.print(doc);
        }
    };
    if follow {
        cx.on_interrupt(Interrupt::Soft(Some((
            "plays_stop",
            json!({ "stream": stream }),
        ))));
        cx.call_into(
            stream,
            "plays",
            json!({ "games": ids, "stream": stream }),
            |a| match a {
                Ok(_) => json!({ "event": "_ended" }),
                Err(f) => json!({ "event": "_ended", "message": f.message }),
            },
        );
        cx.call_into(
            stream,
            "sleep",
            json!({ "ms": UP_WAIT_MS }),
            |_| json!({ "event": "_late" }),
        );
        took(News::default());
    } else {
        cx.on_interrupt(Interrupt::Soft(None));
        let news = feed.borrow_mut().start();
        took(news);
    }
    let over = done.clone();
    let ends = Box::pin(poll_fn(move |_| {
        if over.get() {
            Poll::Ready(Ok(Value::Null))
        } else {
            Poll::Pending
        }
    }));
    let reading = cx.read_stream(stream, ends, |e| {
        if done.get() {
            return;
        }
        let news = feed.borrow_mut().event(&e);
        took(news);
    });
    if cx.or_stop(reading).await.is_none() {
        cx.st_mut(|st| st.streams.remove(&stream));
        return cx.land(vec![note("^C · stopped")]);
    }
    if follow && feed.borrow().follow {
        cx.tell("plays_stop", json!({ "stream": stream }));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::testing::Term;
    use super::*;

    pub(in crate::shell) const WEMBY: i64 = 1641705;
    const CASTLE: i64 = 1642264;
    pub(in crate::shell) const FLAGG: i64 = 1642843;
    pub(in crate::shell) const GAME: &str = "0022600400";

    thread_local! {
        pub(in crate::shell) static NOW: Cell<&'static str> = const { Cell::new("2026-12-22T20:00:00-05:00") };
    }

    /// The tests' clock: half an hour after the games' time, until one moves it.
    pub(in crate::shell) fn now() -> i64 {
        epoch_seconds(NOW.get()).unwrap()
    }

    fn play(id: i64, team: &str, who: (i64, &str), words: &str, points: i64) -> Value {
        json!({
            "play_id": id, "position": id * 10, "period": 3, "clock": "PT07M23.00S",
            "kind": if points == 2 { "2pt" } else { "rebound" }, "team": team, "player_id": who.0, "player": who.1,
            "words": words, "note": null, "made": null, "points": points,
            "away_score": 70 + id, "home_score": 71, "players": [who.0],
        })
    }

    pub(in crate::shell) fn dunk(id: i64) -> Value {
        let mut p = play(
            id,
            "SAS",
            (WEMBY, "V. Wembanyama"),
            "makes alley-oop dunk",
            2,
        );
        p["note"] = json!("24 pts, S. Castle assist");
        p["players"] = json!([WEMBY, CASTLE]);
        p
    }

    pub(in crate::shell) fn board(id: i64) -> Value {
        play(id, "DAL", (FLAGG, "C. Flagg"), "defensive rebound", 0)
    }

    fn sub(id: i64, team: &str, who: (i64, &str), words: &str) -> Value {
        let mut p = play(id, team, who, words, 0);
        p["kind"] = json!("substitution");
        p
    }

    pub(in crate::shell) fn change(rev: i64, plays: &[Value], gone: &[i64], last: bool) -> Value {
        json!({ "event": "plays", "data": {
            "game_id": GAME, "game_date": "2026-12-22", "rev": rev, "final": last, "plays": plays, "gone": gone,
        }})
    }

    pub(in crate::shell) fn game(id: &str, away: &str, home: &str, status: &str) -> Value {
        json!({
            "game_id": id, "game_date": "2026-12-22", "away_team": away, "home_team": home,
            "away_score": 78, "home_score": 71, "status": status, "start_time_et": "19:30",
        })
    }

    fn player(name: &str, nba: i64, team: &str, r#where: &str) -> Value {
        json!({ "name": name, "team": team, "pos": "C", "nbaId": nba, "espnId": nba, "where": r#where })
    }

    /// A shell in a team's folder, with tonight's games; its first plays are `plays` at rev 40.
    pub(in crate::shell) fn term(games: Value, plays: Vec<Value>) -> Term {
        let week = json!({
            "teamId": 7, "label": "Paint Beasts · week 10", "days": [],
            "you": { "name": "Paint Beasts" }, "opp": { "name": "Lvl. 9 Ogres" },
            "players": [
                player("Victor Wembanyama", WEMBY, "SAS", "roster"),
                player("Cooper Flagg", FLAGG, "DAL", "opp"),
                player("Coby White", 1629632, "CHI", "fa"),
            ],
        });
        term_in(week, games, plays)
    }

    /// The same in a team whose week is this one.
    pub(in crate::shell) fn term_in(week: Value, games: Value, plays: Vec<Value>) -> Term {
        let mut t = Term::new();
        t.host.answer("week", move |_| Ok(week.clone()));
        t.host.answer("games", move |_| {
            Ok(json!({ "date": "2026-12-22", "games": games }))
        });
        t.host.answer("game_plays", move |a| {
            Ok(match a["gameId"].as_str() {
                Some(GAME) => json!({ "game_id": GAME, "rev": 40, "final": false, "plays": plays }),
                _ => json!({ "rev": 0, "final": false, "plays": [] }),
            })
        });
        t.host.hold("plays");
        t.host.hold("sleep");
        t.shell.set_world(
            serde_json::from_value(json!({
                "teams": [{ "id": 7, "name": "Paint Beasts" }], "signedIn": true, "user": "u1",
                "page": { "label": "Week", "team": 7 },
            }))
            .unwrap(),
        );
        t.flush();
        t
    }

    fn one_game() -> Value {
        json!([game(GAME, "SAS", "DAL", "in_progress")])
    }

    pub(in crate::shell) fn stream(t: &Term) -> u32 {
        t.host.calls_of("plays").last().expect("a stream")["stream"]
            .as_u64()
            .unwrap() as u32
    }

    pub(in crate::shell) fn push(t: &mut Term, e: Value) {
        let s = stream(t);
        t.shell.event(s, e);
        t.flush();
    }

    pub(in crate::shell) fn up(t: &mut Term) {
        push(t, json!({ "event": "_up" }));
    }

    #[test]
    fn what_was_asked() {
        let ask = |line: &str| parse(&super::super::paths::tokenize(line));
        let wemby = ask("wemby -n 20 --scoring").unwrap();
        assert_eq!(
            (wemby.names, wemby.past, wemby.scoring),
            (vec!["wemby".to_string()], Some(20), true)
        );
        assert_eq!(ask("-n5 --once").unwrap().past, Some(5));
        assert_eq!(
            ask("\"victor wembanyama\"").unwrap().names,
            ["victor wembanyama"]
        );
        let two = ask("victor wembanyama, castle blocks reb -n 5 BLOCK").unwrap();
        assert_eq!(two.names, ["victor wembanyama", "castle"]);
        assert_eq!(two.kinds, [Kind::Rebounds, Kind::Blocks]);
        let night = ask("steals").unwrap();
        assert_eq!((night.names.len(), night.kinds), (0, vec![Kind::Steals]));
        assert!(ask("wemby threes --all").is_err());
        assert!(ask("wemby -n").is_err());
        assert!(ask("wemby -n lots").is_err());
        assert!(ask("--every").unwrap_err().starts_with("no flag --every"));
        assert!(ask("--all --scoring").is_err());
    }

    #[test]
    fn a_kind_counts_for_whom_the_box_score_counts_it() {
        let of = |v: Value| serde_json::from_value::<Play>(v).unwrap();
        let mut made = dunk(1);
        made["made"] = json!(true);
        let dunk = of(made);
        let steal = {
            let mut p = play(2, "SAS", (CASTLE, "S. Castle"), "steal", 0);
            p["kind"] = json!("steal");
            of(p)
        };
        let drawn = {
            let mut p = play(3, "DAL", (FLAGG, "C. Flagg"), "shooting foul", 0);
            p["kind"] = json!("foul");
            p["players"] = json!([FLAGG, WEMBY]);
            of(p)
        };
        let team = {
            let mut p = board(4);
            p["player_id"] = Value::Null;
            p["players"] = json!([]);
            of(p)
        };
        let keep = |kinds: &[Kind], who: &[i64]| Keep {
            kinds: kinds.to_vec(),
            theirs_only: !who.is_empty(),
            people: who
                .iter()
                .map(|id| {
                    let person = Person {
                        name: "him".into(),
                        side: Side::Asked,
                    };
                    (*id, person)
                })
                .collect(),
            ..Default::default()
        };
        // The dunk is Wembanyama's basket and Castle's assist.
        assert!(keep(&[Kind::Scoring], &[WEMBY]).takes(&dunk));
        assert!(!keep(&[Kind::Scoring], &[CASTLE]).takes(&dunk));
        assert!(keep(&[Kind::Assists], &[CASTLE]).takes(&dunk));
        assert!(!keep(&[Kind::Assists], &[WEMBY]).takes(&dunk));
        assert!(!keep(&[Kind::Threes], &[]).takes(&dunk));
        assert!(keep(&[], &[CASTLE]).takes(&dunk), "he is in it");
        // Kinds add up.
        assert!(keep(&[Kind::Threes, Kind::Steals], &[]).takes(&steal));
        // The foul is Flagg's, and Wembanyama is in it.
        assert!(!keep(&[Kind::Fouls], &[WEMBY]).takes(&drawn));
        assert!(keep(&[], &[WEMBY]).takes(&drawn));
        // A team's rebound is nobody's.
        assert!(keep(&[Kind::Rebounds], &[]).takes(&team));
        assert!(!keep(&[Kind::Rebounds], &[FLAGG]).takes(&team));
        let mavs = Keep {
            kinds: vec![Kind::Rebounds, Kind::Steals],
            team: Some("DAL".into()),
            ..Default::default()
        };
        assert!(mavs.takes(&team) && !mavs.takes(&steal));
        // An assist credited late is news to who asked for assists, not to who asked for steals.
        let before = Play {
            players: vec![WEMBY],
            ..dunk.clone()
        };
        assert!(keep(&[Kind::Assists], &[CASTLE]).credits(&before, &dunk));
        assert!(!keep(&[Kind::Steals], &[CASTLE]).credits(&before, &dunk));
        assert!(keep(&[], &[CASTLE]).credits(&before, &dunk));
    }

    #[test]
    fn what_the_league_fills_in() {
        assert!(fills_in("misses three", "misses 26-ft step-back three"));
        assert!(fills_in("misses 25-ft three", "misses 26-ft three"));
        assert!(fills_in("foul", "shooting foul"));
        assert!(fills_in("turnover", "turnover, bad pass out of bounds"));
        // As the league sent them on 2026-12-22: before, after, and whether it is a correction.
        let of = |kind: &str, who: Option<i64>, words: &str, points: i64, players: &[i64]| Play {
            kind: kind.into(),
            team: Some("GSW".into()),
            player_id: who,
            words: words.into(),
            points,
            players: players.to_vec(),
            ..Default::default()
        };
        for (before, after, corrects) in [
            (
                of("2pt", Some(1), "makes 11-ft shot", 2, &[1]),
                of("2pt", Some(1), "makes 11-ft floating jumper", 2, &[1]),
                false,
            ),
            (
                of("2pt", Some(1), "makes shot", 2, &[1]),
                of("2pt", Some(1), "makes running dunk", 2, &[1]),
                false,
            ),
            (
                of("3pt", Some(1), "makes three", 3, &[1]),
                of("3pt", Some(1), "makes step-back three", 3, &[1, 2]),
                false,
            ),
            (
                of("turnover", None, "team turnover", 0, &[]),
                of("turnover", Some(1), "turnover, bad pass", 0, &[1]),
                false,
            ),
            (
                of("foul", None, "foul", 0, &[]),
                of("foul", Some(1), "shooting foul", 0, &[1, 2]),
                false,
            ),
            (
                of("3pt", Some(1), "misses 24-ft three", 0, &[1]),
                of("2pt", Some(1), "misses 20-ft jumper", 0, &[1]),
                true,
            ),
            (
                of("violation", Some(1), "violation", 0, &[1]),
                of("violation", Some(2), "kicked ball violation", 0, &[2]),
                true,
            ),
            // An assist taken away.
            (
                of("2pt", Some(1), "makes layup", 2, &[1, 2]),
                of("2pt", Some(1), "makes layup", 2, &[1]),
                true,
            ),
            (
                of("rebound", Some(1), "offensive rebound", 0, &[1]),
                of("rebound", Some(1), "defensive rebound", 0, &[1]),
                true,
            ),
        ] {
            assert_eq!(after.corrects(&before), corrects, "{before:?} {after:?}");
        }
        assert!(!fills_in("offensive rebound", "defensive rebound"));
        assert!(!fills_in("makes layup", "misses layup"));
        assert!(!fills_in(
            "makes free throw 1 of 2",
            "misses free throw 1 of 2"
        ));
    }

    #[test]
    fn teams_and_games_by_name() {
        let code = |n: &str| team_of(n).map(|t| t.code);
        assert_eq!(code("SAS"), Some("SAS"));
        assert_eq!(code("the spurs"), Some("SAS"));
        assert_eq!(code("san antonio"), Some("SAS"));
        assert_eq!(code("Golden State Warriors"), Some("GSW"));
        assert_eq!(code("gs"), Some("GSW"));
        assert_eq!(code("los angeles"), None, "two teams");
        assert_eq!(code("wemby"), None);
        let pair = |n: &str| pair_of(n).map(|(a, b)| (a.code, b.code));
        for n in [
            "sas@dal",
            "spurs at mavs",
            "sas dal",
            "SAS-DAL",
            "san antonio vs. dallas",
        ] {
            assert_eq!(pair(n), Some(("SAS", "DAL")), "{n}");
        }
        assert_eq!(pair("shai gilgeous-alexander"), None);
        assert_eq!(pair("spurs spurs"), None);
    }

    #[test]
    fn a_change_is_laid_over_the_one_before_it() {
        let of = |v: Value| serde_json::from_value::<Change>(v["data"].clone()).unwrap();
        let held: Plays =
            serde_json::from_value(json!({ "rev": 4, "plays": [board(1), dunk(2)] })).unwrap();
        assert_eq!(
            lay(&held, &of(change(4, &[board(3)], &[], false))),
            Laid::Held
        );
        assert_eq!(
            lay(&held, &of(change(6, &[board(3)], &[], false))),
            Laid::Missed
        );
        let mut late = board(5);
        late["position"] = json!(15);
        let Laid::Next(next) = lay(&held, &of(change(5, &[late, dunk(3)], &[2], true))) else {
            panic!("the next one")
        };
        let ids: Vec<i64> = next.plays.iter().map(|p| p.play_id).collect();
        assert_eq!((next.rev, next.r#final, ids), (5, true, vec![1, 5, 3]));
    }

    #[test]
    fn follows_a_players_game() {
        // His name is his own plays; the whole of his game, him marked, is asked for.
        let mut t = term(one_game(), vec![board(1), dunk(2)]);
        t.run("plays wembanyama --once");
        let all = t.all();
        assert!(all.contains("V. Wembanyama makes"), "{all}");
        assert!(!all.contains("C. Flagg"), "{all}");
        let mut t = term(one_game(), vec![board(1), dunk(2)]);
        t.run("plays wembanyama --all");
        assert_eq!(t.host.calls_of("plays")[0]["games"], json!([GAME]));
        assert!(
            t.host.calls_of("game_plays").is_empty(),
            "the stream comes up first"
        );
        up(&mut t);
        assert_eq!(
            t.host.calls_of("game_plays"),
            vec![json!({ "date": "2026-12-22", "gameId": GAME })]
        );
        let all = t.all();
        assert!(all.contains("  SAS at DAL · Q3 7:23 · 72–71"), "{all}");
        assert!(
            all.contains("  Q3   7:23  DAL           C. Flagg defensive rebound"),
            "{all}"
        );
        assert!(
            all.contains(
                "  Q3   7:23  SAS  72–71    V. Wembanyama makes alley-oop dunk · 24 pts, S."
            ),
            "{all}"
        );
        assert!(
            all.contains("● Q3 7:23 · SAS 72 DAL 71 · ⌃C stops"),
            "{all}"
        );
        // The next change prints what is new, and nothing twice.
        push(&mut t, change(41, &[board(3)], &[], false));
        push(&mut t, change(41, &[board(3)], &[], false));
        assert_eq!(t.all().matches("C. Flagg defensive rebound").count(), 2);
        assert_eq!(
            t.host.calls_of("game_plays").len(),
            1,
            "no read for a pushed change"
        );
        // The game's end ends it, and the stream.
        push(&mut t, change(42, &[dunk(9)], &[], true));
        let all = t.all();
        assert!(all.contains("  Final  SAS 79 DAL 71"), "{all}");
        assert_eq!(t.cursor_row().1, "/week/paint-beasts ❯");
        assert_eq!(t.host.calls_of("plays_stop").len(), 1);
    }

    #[test]
    fn a_correction_is_printed_only_when_what_happened_changed() {
        let mut t = term(one_game(), vec![board(1), dunk(2)]);
        t.run("plays spurs -n 1");
        up(&mut t);
        // His total, the score after it and its place moved: the same dunk.
        let mut same = dunk(2);
        same["note"] = json!("22 pts, S. Castle assist");
        same["away_score"] = json!(70);
        same["position"] = json!(21);
        push(&mut t, change(41, &[same], &[], false));
        assert!(!t.all().contains("corrected"), "{}", t.all());
        // Nor is it one when the league fills in what it wrote down in a hurry, or measures again.
        let mut filled = dunk(2);
        filled["words"] = json!("makes 2-ft driving alley-oop dunk");
        push(&mut t, change(42, &[filled], &[], false));
        assert!(!t.all().contains("corrected"), "{}", t.all());
        let mut other = dunk(2);
        other["player_id"] = json!(CASTLE);
        other["player"] = json!("S. Castle");
        other["words"] = json!("makes tip layup");
        push(&mut t, change(43, &[other], &[], false));
        assert!(
            t.all().contains("corrected: S. Castle makes tip layup"),
            "{}",
            t.all()
        );
        // One from before what was printed was never on screen.
        let mut old = board(1);
        old["words"] = json!("offensive rebound");
        push(&mut t, change(44, &[old], &[], false));
        assert!(!t.all().contains("offensive rebound"));
        push(&mut t, change(45, &[], &[1], false));
        assert!(!t.all().contains("taken back"));
        push(&mut t, change(46, &[], &[2], false));
        assert!(
            t.all()
                .contains("  Q3   7:23  SAS           taken back: S. Castle makes tip layup"),
            "{}",
            t.all()
        );
    }

    #[test]
    fn a_missed_change_reads_the_game_again() {
        let mut t = term(one_game(), vec![board(1)]);
        t.run("plays spurs");
        up(&mut t);
        t.host.answer("game_plays", |_| {
            Ok(json!({ "rev": 42, "final": false, "plays": [board(1), dunk(2), board(3)] }))
        });
        // 41 never came.
        push(&mut t, change(42, &[board(3)], &[], false));
        assert_eq!(t.host.calls_of("game_plays").len(), 2);
        assert_eq!(t.all().matches("makes alley-oop dunk").count(), 1);
        assert_eq!(t.all().matches("C. Flagg defensive").count(), 2);
        // A read still behind the push isn't asked for in a loop: the next change asks again.
        push(&mut t, change(50, &[board(4)], &[], false));
        assert_eq!(t.host.calls_of("game_plays").len(), 3);
        push(&mut t, change(51, &[board(5)], &[], false));
        assert_eq!(t.host.calls_of("game_plays").len(), 4);
    }

    #[test]
    fn a_dropped_stream_reads_the_game_again_once_it_is_back() {
        let mut t = term(one_game(), vec![board(1)]);
        t.run("plays spurs");
        up(&mut t);
        push(&mut t, json!({ "event": "_lost" }));
        assert!(t.all().contains("the stream dropped: reconnecting"));
        assert_eq!(t.host.calls_of("game_plays").len(), 1);
        t.host.answer("game_plays", |_| {
            Ok(json!({ "rev": 60, "final": true, "plays": [board(1), dunk(2)] }))
        });
        up(&mut t);
        let all = t.all();
        assert!(
            all.contains("makes alley-oop dunk") && all.contains("Final  SAS 72 DAL 71"),
            "{all}"
        );
        assert_eq!(t.cursor_row().1, "/week/paint-beasts ❯");
    }

    #[test]
    fn grep_reads_the_whole_game_and_goes_on_with_it() {
        let mut plays: Vec<Value> = (1..=60).map(board).collect();
        plays[1] = dunk(2);
        let mut t = term(one_game(), plays);
        t.run("plays spurs | grep dunk");
        up(&mut t);
        let dunks = |t: &mut Term| t.all().matches("makes alley-oop dunk").count();
        // Far behind the last few that plays alone starts with.
        assert_eq!(dunks(&mut t), 1, "{}", t.all());
        assert!(!t.all().contains("rebound"), "{}", t.all());
        assert!(t.screen().last().unwrap().contains("⌃C stops"));
        push(&mut t, change(41, &[board(61)], &[], false));
        assert!(!t.all().contains("rebound"), "{}", t.all());
        push(&mut t, change(42, &[dunk(62)], &[], false));
        assert_eq!(dunks(&mut t), 2, "{}", t.all());
        push(&mut t, change(43, &[board(63)], &[], true));
        let all = t.all();
        assert!(all.contains("Final  SAS 133 DAL 71"), "{all}");
        assert!(!all.contains("rebound") && !all.contains("no row"), "{all}");
        assert_eq!(t.cursor_row().1, "/week/paint-beasts ❯");
        // `tail -f` starts from the last ten, as it does alone.
        let mut plays: Vec<Value> = (1..=60).map(board).collect();
        plays[1] = dunk(2);
        let mut t = term(one_game(), plays);
        t.run("tail -f spurs | grep dunk");
        up(&mut t);
        assert_eq!(dunks(&mut t), 0, "{}", t.all());
        push(&mut t, change(41, &[dunk(61)], &[], false));
        assert_eq!(dunks(&mut t), 1, "{}", t.all());
    }

    #[test]
    fn a_pipe_that_waits_for_the_end_works_on_what_has_happened() {
        let mut plays: Vec<Value> = (1..=60).map(board).collect();
        plays[1] = dunk(2);
        let mut t = term(one_game(), plays);
        // Its plays and nothing else of it: no heading is counted.
        t.run("clear").run("plays spurs | wc");
        assert_eq!(t.screen()[1], "60", "{}", t.all());
        t.run("clear").run("plays spurs | grep dunk | wc");
        assert_eq!(t.screen()[1], "1", "{}", t.all());
        // None to count is said, not counted.
        t.run("clear").run("plays spurs blocks | wc");
        assert_eq!(t.screen()[1], "  no blocks by the Spurs yet", "{}", t.all());
        t.run("clear").run("plays spurs -n 5 --once | grep dunk");
        assert!(t.screen()[1].contains("no row has that"), "{}", t.all());
        assert!(t.host.calls_of("plays").is_empty(), "nothing to follow");
    }

    #[test]
    fn a_pipe_on_a_night_without_your_players_says_so() {
        let over = json!([game(GAME, "SAS", "DAL", "final")]);
        let mut t = term(over, vec![]);
        t.run("cd /week/paint-beasts");
        for line in ["plays | wc", "plays | grep dunk | wc", "plays | sort"] {
            t.run("clear").run(line);
            let said = "  no plays by your players or theirs in these games";
            assert_eq!(t.screen()[1], said, "{}", t.all());
        }
    }

    #[test]
    fn a_play_is_searched_whole_however_narrow_the_screen() {
        let mut t = term(one_game(), vec![dunk(2), board(3)]);
        t.shell.resize(48, 24);
        t.run("clear")
            .run("plays spurs --once | grep dunk · 24 pts");
        let all = t.all();
        // Wrapped once it is found, no word of it lost.
        for part in ["Wembanyama", "alley-oop", "S. Castle assist"] {
            assert!(all.contains(part), "{all}");
        }
        assert!(t.screen().iter().all(|r| r.chars().count() <= 48), "{all}");
    }

    #[test]
    fn what_goes_wrong_is_said_past_the_pipe() {
        let mut t = term(one_game(), vec![]);
        t.host
            .answer("game_plays", |_| Err(Failure::new("the API is down")));
        t.run("plays spurs --once | grep dunk");
        let all = t.all();
        assert!(all.contains("can't be read: the API is down"), "{all}");
        assert!(!all.contains("no row"), "{all}");
        let mut t = term(one_game(), vec![board(2)]);
        t.run("plays spurs | grep dunk");
        t.host
            .release("plays", Err(Failure::new("plays aren't pushed here")));
        t.flush();
        assert!(t.all().contains("run it again for what comes next"));
    }

    #[test]
    fn a_stream_that_never_comes_up_still_shows_the_past() {
        let mut t = term(one_game(), vec![dunk(2)]);
        t.run("plays spurs");
        t.host.release("sleep", Ok(Value::Null));
        t.flush();
        assert!(t.all().contains("makes alley-oop dunk"), "{}", t.all());
        // Up at last: what came in between is read.
        up(&mut t);
        assert_eq!(t.host.calls_of("game_plays").len(), 2);
        assert_eq!(t.all().matches("makes alley-oop dunk").count(), 1);
        // A host that can't stream says so, after the past plays.
        let mut t = term(one_game(), vec![dunk(2)]);
        t.run("plays spurs");
        t.host
            .release("plays", Err(Failure::new("plays aren't pushed here")));
        t.flush();
        let all = t.all();
        let past = all.find("makes alley-oop dunk").expect("the past plays");
        let why = all.find("plays aren't pushed here: run it again for what comes next");
        assert!(why.is_some_and(|at| at > past), "{all}");
        assert_eq!(t.cursor_row().1, "/week/paint-beasts ❯");
    }

    #[test]
    fn ctrl_c_stops_it() {
        let mut t = term(one_game(), vec![dunk(2)]);
        t.run("plays spurs");
        up(&mut t);
        let s = stream(&t);
        t.keys("\x03");
        assert_eq!(t.host.calls_of("plays_stop"), vec![json!({ "stream": s })]);
        assert!(t.all().contains("^C · stopped"));
        assert_eq!(t.cursor_row().1, "/week/paint-beasts ❯");
        // What was on its way is dropped.
        t.shell.event(s, change(41, &[board(3)], &[], false));
        t.flush();
        assert!(!t.all().contains("C. Flagg"));
        t.run("pwd");
        assert!(t.all().contains("/week/paint-beasts\n"));
    }

    #[test]
    fn a_team_folder_follows_the_matchup() {
        let games = json!([
            game("0022600399", "CHI", "MIA", "final"),
            game(GAME, "SAS", "DAL", "in_progress"),
            game("0022600401", "LAL", "GSW", "scheduled"),
        ]);
        let nobody = play(3, "DAL", (202681, "K. Irving"), "misses three", 0);
        let mut t = term(games, vec![board(1), nobody.clone()]);
        t.run("plays");
        assert_eq!(
            t.host.calls_of("plays")[0]["games"],
            json!([GAME, "0022600401"]),
            "not the one that is over"
        );
        up(&mut t);
        assert_eq!(
            t.host.calls_of("game_plays").len(),
            1,
            "nothing to read before a tip"
        );
        let all = t.all();
        assert!(all.contains("  Final  CHI 78 MIA 71"), "{all}");
        assert!(
            all.contains("  Q3   7:23  theirs  C. Flagg defensive rebound\n"),
            "{all}"
        );
        assert!(!all.contains("K. Irving"), "{all}");
        assert!(all.contains("  To tip  LAL at GSW 12:30 AM"), "{all}");
        assert!(all.contains("● 1 game on · 1 to tip · ⌃C stops"), "{all}");
        let mut both = dunk(4);
        both["players"] = json!([WEMBY, FLAGG]);
        both["note"] = json!("drawn by Flagg");
        push(&mut t, change(41, &[both], &[], false));
        let all = t.all();
        assert!(
            all.contains(
                "  Q3   7:23  both    V. Wembanyama makes alley-oop dunk · drawn by Flagg ·\n                     SAS 74 DAL 71"
            ),
            "{all}"
        );
        // Castle is nobody's; once the league gives Wembanyama the assist, it is a play to print.
        let mut his = play(5, "SAS", (CASTLE, "S. Castle"), "makes cutting layup", 2);
        push(&mut t, change(42, &[his.clone()], &[], false));
        assert!(!t.all().contains("S. Castle makes"), "{}", t.all());
        his["players"] = json!([CASTLE, WEMBY]);
        push(&mut t, change(43, &[his], &[], false));
        assert!(
            t.all()
                .contains("  Q3   7:23  yours   S. Castle makes cutting layup · SAS 75 DAL 71"),
            "{}",
            t.all()
        );
        // One on screen already is said again when one of theirs is credited in it.
        let mut hers = dunk(6);
        hers["players"] = json!([WEMBY]);
        push(&mut t, change(44, &[hers.clone()], &[], false));
        hers["players"] = json!([WEMBY, FLAGG]);
        push(&mut t, change(45, &[hers], &[], false));
        assert_eq!(t.all().matches("corrected: ").count(), 1, "{}", t.all());
    }

    #[test]
    fn a_game_put_off_is_not_waited_for() {
        let games = json!([
            game(GAME, "SAS", "DAL", "in_progress"),
            game("0022600401", "LAL", "GSW", "scheduled"),
        ]);
        let mut t = term(games, vec![dunk(2)]);
        t.run("cd /scout").run("plays");
        up(&mut t);
        push(&mut t, change(41, &[dunk(3)], &[], true));
        assert!(
            t.all().contains("the plays come as they happen"),
            "the other may begin yet: {}",
            t.all()
        );
        NOW.set("2026-12-22T22:31:00-05:00");
        up(&mut t);
        assert!(
            t.all().contains("LAL at GSW hasn't begun, hours after its"),
            "{}",
            t.all()
        );
        assert_eq!(t.cursor_row().1, "/scout ❯");
    }

    #[test]
    fn a_game_listed_as_over_is_over() {
        let games = json!([
            game("0022600399", "CHI", "MIA", "final"),
            game(GAME, "SAS", "DAL", "in_progress"),
        ]);
        // Its plays were never kept: `term` answers rev 0 and not final.
        let mut t = term(games, vec![dunk(2)]);
        t.run("cd /scout").run("plays -n 5");
        up(&mut t);
        assert!(t.all().contains("  Final  CHI 78 MIA 71"), "{}", t.all());
        push(&mut t, change(41, &[dunk(3)], &[], true));
        assert_eq!(t.cursor_row().1, "/scout ❯");
    }

    #[test]
    fn a_read_that_fails_is_asked_again() {
        let mut t = term(one_game(), vec![]);
        t.host
            .answer("game_plays", |_| Err(Failure::new("the API is down")));
        t.run("plays spurs");
        up(&mut t);
        assert!(t.all().contains("can't be read: the API is down"));
        // Its past comes late, and is still only the last few.
        t.host.answer("game_plays", |_| {
            let plays: Vec<Value> = (1..=200).map(board).collect();
            Ok(json!({ "rev": 200, "final": false, "plays": plays }))
        });
        push(&mut t, json!({ "event": "_again", "game": GAME }));
        let boards = |t: &mut Term| t.all().matches("C. Flagg defensive rebound").count();
        assert_eq!(boards(&mut t), PAST_ONE, "{}", t.all());
        push(&mut t, change(201, &[board(201)], &[], false));
        assert_eq!(boards(&mut t), PAST_ONE + 1);
        // The last change of the game waits for a read that fails: it is still the last.
        t.host.hold("game_plays");
        up(&mut t);
        push(&mut t, change(202, &[dunk(202)], &[], true));
        assert!(!t.all().contains("Final"));
        t.host
            .release("game_plays", Err(Failure::new("the API is down")));
        t.flush();
        assert!(t.all().contains("Final  SAS 272 DAL 71"), "{}", t.all());
        assert_eq!(t.cursor_row().1, "/week/paint-beasts ❯");
    }

    #[test]
    fn elsewhere_it_is_the_scoring_plays_of_every_game() {
        let mut t = term(one_game(), vec![board(1), dunk(2)]);
        t.run("cd /scout").run("plays");
        up(&mut t);
        let all = t.all();
        assert!(all.contains("  SAS at DAL · Q3 7:23 · 72–71"), "{all}");
        assert!(
            all.contains("  Q3   7:23  SAS  V. Wembanyama makes alley-oop dunk"),
            "{all}"
        );
        assert!(!all.contains("C. Flagg"), "{all}");
        // A basket the league waved off is no scoring play any more: it was printed, so it is said.
        let mut off = dunk(2);
        off["words"] = json!("misses alley-oop dunk");
        off["points"] = json!(0);
        push(&mut t, change(41, &[off, board(3)], &[], false));
        let all = t.all();
        assert!(
            all.contains("corrected: V. Wembanyama misses alley-oop dunk"),
            "{all}"
        );
        assert!(!all.contains("C. Flagg"), "{all}");
        t.keys("\x03").run("plays --all");
        up(&mut t);
        assert!(
            t.all().contains("C. Flagg defensive rebound"),
            "{}",
            t.all()
        );
    }

    #[test]
    fn the_latest_game_when_there_is_none_tonight() {
        let mut t = term(json!([]), vec![dunk(2)]);
        t.host.answer("games", |a| {
            Ok(match a["date"].as_str() {
                None => json!({ "date": "2026-12-22", "games": [] }),
                Some(d) => {
                    let mut g = game(GAME, "SAS", "DAL", "final");
                    g["game_date"] = json!(d);
                    json!({ "date": d, "games": [g] })
                }
            })
        });
        t.host.answer("team_games", |a| {
            assert_eq!(a["team"], "SAS");
            Ok(json!({ "schedule": [
                { "date": "2026-12-18", "opponent": "LAL", "status": "final" },
                { "date": "2026-12-20", "opponent": "DAL", "status": "final" },
                { "date": "2026-12-23", "opponent": "HOU", "status": "scheduled" },
            ] }))
        });
        t.host.answer("game_plays", |a| {
            assert_eq!(a["date"], "2026-12-20");
            Ok(json!({ "rev": 300, "final": true, "plays": [dunk(2)] }))
        });
        t.run("plays wembanyama");
        let all = t.all();
        assert!(all.contains("  SAS at DAL · Dec 20"), "{all}");
        assert!(all.contains("Final  SAS 72 DAL 71"), "{all}");
        assert!(t.host.calls_of("plays").is_empty(), "nothing to follow");
        t.run("plays spurs hawks");
        assert!(t
            .all()
            .contains("plays: the Spurs and the Hawks haven't met this season"));
        t.run("cd /").run("plays");
        assert!(t.all().contains("no games tonight"));
    }

    #[test]
    fn once_reads_and_stops() {
        let mut t = term(one_game(), vec![board(1), dunk(2)]);
        t.run("plays wembanyama --once --scoring");
        let all = t.all();
        assert!(
            all.contains("makes alley-oop dunk") && !all.contains("C. Flagg"),
            "{all}"
        );
        assert!(t.host.calls_of("plays").is_empty());
        assert_eq!(t.cursor_row().1, "/week/paint-beasts ❯");
        t.host
            .answer("game_plays", |_| Err(Failure::new("the API is down")));
        t.run("plays wembanyama --once");
        assert!(
            t.all()
                .contains("plays: SAS at DAL's plays can't be read: the API is down"),
            "{}",
            t.all()
        );
    }

    #[test]
    fn kinds_of_play() {
        let mut made = dunk(2);
        made["made"] = json!(true);
        let hers = play(3, "SAS", (CASTLE, "S. Castle"), "offensive rebound", 0);
        let plays = vec![board(1), made, hers];
        let mut t = term(one_game(), plays.clone());
        // A team's rebounds are its own; both sides' take the game's name.
        t.run("plays spurs rebounds --once");
        let all = t.all();
        assert!(all.contains("S. Castle offensive rebound"), "{all}");
        assert!(!all.contains("C. Flagg") && !all.contains("dunk"), "{all}");
        let mut t = term(one_game(), plays.clone());
        t.run("plays sas@dal reb --once");
        let all = t.all();
        assert!(
            all.contains("S. Castle") && all.contains("C. Flagg"),
            "{all}"
        );
        // Nothing of the kind says so.
        let mut t = term(one_game(), plays.clone());
        t.run("plays wembanyama steals blocks --once");
        assert!(
            t.all()
                .contains("no steals or blocks by Victor Wembanyama yet"),
            "{}",
            t.all()
        );
        // In a matchup, of the players on both sides.
        let mut t = term(one_game(), plays.clone());
        t.run("plays rebounds");
        up(&mut t);
        let all = t.all();
        assert!(all.contains("theirs  C. Flagg defensive"), "{all}");
        assert!(!all.contains("S. Castle") && !all.contains("dunk"), "{all}");
        assert!(all.contains("● 1 game on · rebounds · ⌃C stops"), "{all}");
        push(&mut t, change(41, &[dunk(4), board(5)], &[], false));
        let all = t.all();
        assert!(!all.contains("dunk"), "{all}");
        assert_eq!(all.matches("C. Flagg defensive").count(), 2, "{all}");
        // Anywhere else, of the night: these in place of the scoring plays.
        let mut t = term(one_game(), plays);
        t.run("cd /scout").run("plays rebounds --once");
        let all = t.all();
        assert!(
            all.contains("S. Castle") && all.contains("C. Flagg"),
            "{all}"
        );
        assert!(!all.contains("dunk"), "{all}");
    }

    #[test]
    fn several_players() {
        let games = json!([
            game(GAME, "SAS", "DAL", "in_progress"),
            game("0022600401", "LAL", "GSW", "in_progress"),
        ]);
        let mut t = term(games, vec![board(1), dunk(2), board(3)]);
        t.run("plays wembanyama, flagg");
        up(&mut t);
        assert_eq!(
            t.host.calls_of("plays")[0]["games"],
            json!([GAME]),
            "one game, as they play each other"
        );
        let all = t.all();
        assert!(
            all.contains("SAS  72–71    V. Wembanyama makes alley-oop dunk"),
            "{all}"
        );
        assert!(all.contains("DAL           C. Flagg defensive"), "{all}");
        let mut t = term(one_game(), vec![board(1), dunk(2)]);
        t.run("plays spurs, flagg --once");
        assert!(t.all().contains("commas are for players"), "{}", t.all());
    }

    #[test]
    fn substitutions_share_a_line_by_side() {
        let subs = vec![
            sub(1, "SAS", (WEMBY, "V. Wembanyama"), "checks out"),
            sub(2, "DAL", (FLAGG, "C. Flagg"), "checks in"),
            sub(3, "SAS", (1, "L. Kornet"), "checks in"),
            sub(4, "DAL", (2, "K. Irving"), "checks out"),
            dunk(5),
        ];
        let mut t = term(one_game(), subs);
        t.run("plays spurs --once -n 2");
        let all = t.all();
        assert!(all.contains("in C. Flagg · out K. Irving"), "{all}");
        assert!(
            !all.contains("L. Kornet"),
            "two lines, a side's substitutions one of them: {all}"
        );
        t.run("plays spurs --once");
        assert!(
            t.all().contains("in L. Kornet · out V. Wembanyama"),
            "{}",
            t.all()
        );
        // Out and in again minutes later, with nothing printed between.
        let mut back = sub(2, "SAS", (WEMBY, "V. Wembanyama"), "checks in");
        back["clock"] = json!("PT02M10.00S");
        let out = sub(1, "SAS", (WEMBY, "V. Wembanyama"), "checks out");
        let mut t = term(one_game(), vec![out, back]);
        t.run("plays --once");
        let all = t.all();
        assert!(
            all.contains("7:23  yours   out V. Wembanyama")
                && all.contains("2:10  yours   in V. Wembanyama"),
            "{all}"
        );
    }

    #[test]
    fn tab_and_help() {
        let mut t = term(one_game(), vec![]);
        t.keys("plays wem\t");
        assert_eq!(
            t.cursor_row().1,
            "/week/paint-beasts ❯ plays Victor Wembanyama"
        );
        t.keys("\x15plays spu\t");
        assert_eq!(t.cursor_row().1, "/week/paint-beasts ❯ plays Spurs");
        t.keys(" --o\t");
        assert_eq!(t.cursor_row().1, "/week/paint-beasts ❯ plays Spurs --once");
        // After a name, what to see of it: each kind once.
        t.keys("\x15plays spurs reb\t");
        assert_eq!(
            t.cursor_row().1.trim_end(),
            "/week/paint-beasts ❯ plays spurs rebounds"
        );
        t.keys("\x15plays Victor Wembanyama th\t");
        assert_eq!(
            t.cursor_row().1.trim_end(),
            "/week/paint-beasts ❯ plays Victor Wembanyama threes"
        );
        t.keys("\x15plays victor wembanyama, coo\t");
        assert_eq!(
            t.cursor_row().1,
            "/week/paint-beasts ❯ plays victor wembanyama, Cooper Flagg"
        );
        t.keys("\x15plays blo\t");
        assert_eq!(
            t.cursor_row().1.trim_end(),
            "/week/paint-beasts ❯ plays blocks"
        );
        // The matchup's players come before the teams, and no free agent does.
        t.keys("\x15plays \t");
        let all = t.all();
        assert!(all.contains("❯ plays Victor Wembanyama"), "{all}");
        assert!(
            all.contains("Hawks") && !all.contains("Coby White"),
            "{all}"
        );
        t.keys("\x1b").keys("\x15").run("help plays");
        let all = t.all();
        assert!(
            all.contains("--scoring") && all.contains("plays spurs rebounds"),
            "{all}"
        );
    }

    #[test]
    fn clocks_and_days() {
        assert_eq!(clock_text("PT07M23.00S"), "7:23");
        assert_eq!(clock_text("PT00M04.50S"), "0:04");
        assert_eq!(period_name(6), "2OT");
        assert_eq!(day_text("2026-12-20"), "Dec 20");
        assert_eq!(
            eastern("2026-12-22", "19:30").unwrap(),
            "2026-12-22T19:30:00-05:00"
        );
        // The clocks change on March 14 and November 7 in 2027.
        assert!(eastern("2027-03-13", "19:30").unwrap().ends_with("-05:00"));
        assert!(eastern("2027-03-14", "19:30").unwrap().ends_with("-04:00"));
        assert!(eastern("2026-10-31", "19:30").unwrap().ends_with("-04:00"));
        assert!(eastern("2026-11-01", "19:30").unwrap().ends_with("-05:00"));
        assert_eq!(surname("Jaime Jaquez Jr."), "jaquez");
        assert_eq!(surname("Victor Wembanyama"), "wembanyama");
    }

    #[test]
    fn words_wrap_under_themselves() {
        let text = |doc: &Doc| super::super::print::text(&super::super::print::paint(doc, 40));
        let doc = hang(
            vec![dim("  Q3  ")],
            vec![plain("one two "), dim("three four five six seven eight")],
            40,
        );
        assert_eq!(
            text(&doc),
            ["  Q3  one two three four five six seven", "      eight"]
        );
        let doc = hang(
            vec![dim(" ".repeat(20))],
            vec![plain("a wider lead gives way here")],
            40,
        );
        assert_eq!(text(&doc)[1].trim_end(), "    way here");
        // A score stays on one row, and so does a comma with the name before it.
        let doc = hang(
            vec![dim("  Q3  ")],
            vec![
                plain("makes a short tip layup · "),
                whole(plain("SAS 60 DAL 64")),
                dim(", "),
                dim("then more"),
            ],
            40,
        );
        assert_eq!(
            text(&doc),
            [
                "  Q3  makes a short tip layup ·",
                "      SAS 60 DAL 64, then more"
            ]
        );
    }
}
