//! The game view: one of a night's games on the whole screen, drawn with ratatui and kept live. What
//! Scout's game sheet shows (the score by period, both box scores, the plays, the margin with the
//! chance to win, who is out before the tip), with the night's other games a key away.
//!
//! It reaches nothing itself. It says what it wants read ([`Want`]), and its command
//! (`game.rs`) hands it every answer and every push of the live wire as an event. The night's sheet
//! writes the scores and the lines as they change; the plays come as `plays` prints them; the rest
//! (each period's points, the chance to win) is on the game's own read, asked for again as pushes
//! come, at most every [`FRESH_S`].

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line as Row, Span};
use ratatui::widgets::{Axis, Block, BorderType, Chart, Dataset, GraphType, Paragraph};
use ratatui::Frame;
use serde::Deserialize;
use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::dime::epoch_seconds;
use super::plays::{
    clock_of, clock_text, day_text, hang, lay, lines_of, now, period_name, said, team_of, Change,
    Game, Keep, Kind, Laid, Line, Look, Night, People, Person, Plays, Side, KEPT,
};
use super::print::{self, dim, plain, Seg};
use crate::data::{PlayerStats, ViewInput};
use crate::view::{
    fit_sides, middle, num, too_small, wrap, Flow, Key, Screen, StatsView, ACCENT, FORM, MUTED,
    SOFT, TEXT, UP,
};

/// A live game's own read is asked for again once a push finds it this many seconds old.
const FRESH_S: i64 = 30;
/// A read that failed is asked again this much later, then twice that, and so on, this many times.
const RETRY_MS: u32 = 4000;
const RETRIES: u32 = 4;
/// How often a live game is read while nothing pushes.
const TICK_MS: u32 = 30_000;

// ---------------------------------------------------------------------------
// The answers
// ---------------------------------------------------------------------------

/// One player's line (the game's read, and the live wire's sheet, which doesn't say his team).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct BoxLine {
    player_id: i64,
    player_name: String,
    team: Option<String>,
    game_id: Option<String>,
    min: f64,
    fpts: f64,
    pts: f64,
    reb: f64,
    ast: f64,
    stl: f64,
    blk: f64,
    tov: f64,
    fgm: f64,
    fga: f64,
    fg3m: f64,
    ftm: f64,
    fta: f64,
}

/// Where a game stood at a moment.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Moment {
    captured_at: String,
    /// 0 before the clock first ran.
    #[serde(deserialize_with = "or_default")]
    period: i64,
    game_clock: Option<String>,
    home_score: i64,
    away_score: i64,
    /// 1 to tip, 2 on, 3 over
    game_status: i64,
    home_win_chance: Option<f64>,
}

/// A field the API may send as null.
fn or_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

impl Moment {
    fn at(&self) -> i64 {
        epoch_seconds(&self.captured_at).unwrap_or(0)
    }

    fn margin(&self) -> i64 {
        self.away_score - self.home_score
    }

    /// The seconds of the game played by then. Without its clock, a period has just begun.
    fn played(&self) -> u32 {
        const QUARTER: u32 = 12 * 60;
        const OVERTIME: u32 = 5 * 60;
        let period = self.period.clamp(0, 20) as u32;
        let before = period.saturating_sub(1);
        let long = if period > 4 { OVERTIME } else { QUARTER };
        let left = self.game_clock.as_deref().and_then(clock_of);
        let left = left.map_or(long, |(m, s)| (m * 60 + s).min(long));
        if period == 0 {
            return 0;
        }
        before.min(4) * QUARTER + before.saturating_sub(4) * OVERTIME + long - left
    }
}

/// A game's own read (`GET /v1/games/{date}/{game_id}`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Detail {
    game: Game,
    home_periods: Vec<i64>,
    away_periods: Vec<i64>,
    score_history: Vec<Moment>,
    lines: Vec<BoxLine>,
    /// `live` while they are the live feed's, `settled` once the league's box score is stored.
    lines_source: Option<String>,
}

/// The night's sheet, whole or what changed of it (the live wire's `snapshot`, `lines`, `final`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Sheet {
    game_date: String,
    games: Vec<SheetGame>,
    lines: Vec<BoxLine>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct SheetGame {
    game_id: String,
    #[serde(flatten)]
    now: Moment,
}

/// A team's next game (`GET /v1/teams/{team}/live-game`): only who may miss it is read here.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Upcoming {
    game_id: Option<String>,
    injured_players: Vec<Hurt>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Hurt {
    player_id: i64,
    name: String,
    status: String,
    injury_type: Option<String>,
    expected_return: Option<String>,
}

// ---------------------------------------------------------------------------
// The box score's columns
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Col {
    Name,
    Min,
    Pts,
    Reb,
    Ast,
    Stl,
    Blk,
    Tov,
    Fg3,
    Fg,
    Ft,
    Fpts,
}

const COLS: [Col; 12] = [
    Col::Name,
    Col::Min,
    Col::Pts,
    Col::Reb,
    Col::Ast,
    Col::Stl,
    Col::Blk,
    Col::Tov,
    Col::Fg3,
    Col::Fg,
    Col::Ft,
    Col::Fpts,
];

/// What a narrow box gives up, first to last. The column it is sorted by always stays.
const DROPS: [Col; 7] = [
    Col::Ft,
    Col::Fg3,
    Col::Fg,
    Col::Min,
    Col::Tov,
    Col::Blk,
    Col::Stl,
];

/// The least room a name gets before a column goes.
const NAME_W: u16 = 13;

impl Col {
    fn head(self) -> &'static str {
        match self {
            Col::Name => "PLAYER",
            Col::Min => "MIN",
            Col::Pts => "PTS",
            Col::Reb => "REB",
            Col::Ast => "AST",
            Col::Stl => "STL",
            Col::Blk => "BLK",
            Col::Tov => "TO",
            Col::Fg3 => "3PM",
            Col::Fg => "FG",
            Col::Ft => "FT",
            Col::Fpts => "FPTS",
        }
    }

    /// Its width, with the gap before it.
    fn width(self) -> u16 {
        match self {
            Col::Name => NAME_W,
            Col::Fg | Col::Ft => 6,
            Col::Fpts => 5,
            Col::Tov => 3,
            _ => 4,
        }
    }

    fn value(self, l: &BoxLine) -> f64 {
        match self {
            Col::Name => 0.0,
            Col::Min => l.min,
            Col::Pts => l.pts,
            Col::Reb => l.reb,
            Col::Ast => l.ast,
            Col::Stl => l.stl,
            Col::Blk => l.blk,
            Col::Tov => l.tov,
            Col::Fg3 => l.fg3m,
            Col::Fg => l.fgm,
            Col::Ft => l.ftm,
            Col::Fpts => l.fpts,
        }
    }

    fn text(self, l: &BoxLine) -> String {
        match self {
            Col::Fg => format!("{}/{}", num(l.fgm), num(l.fga)),
            Col::Ft => format!("{}/{}", num(l.ftm), num(l.fta)),
            _ => num(self.value(l)),
        }
    }

    /// `a` against `b`, the most first; the same number of makes is better on fewer tries, and then
    /// it is whoever has more fantasy points.
    fn most(self, a: &BoxLine, b: &BoxLine) -> std::cmp::Ordering {
        let tries = |l: &BoxLine| match self {
            Col::Fg => l.fga,
            Col::Ft => l.fta,
            _ => 0.0,
        };
        self.value(b)
            .total_cmp(&self.value(a))
            .then(tries(a).total_cmp(&tries(b)))
            .then(b.fpts.total_cmp(&a.fpts))
            .then_with(|| a.player_name.cmp(&b.player_name))
    }
}

/// The columns a box `width` wide shows, and how much is left for the names.
fn columns(width: u16, sort: Col) -> (Vec<Col>, u16) {
    let mut cols: Vec<Col> = COLS[1..].to_vec();
    let mut drops = DROPS.iter().filter(|c| **c != sort);
    loop {
        // The cursor's mark goes before the name.
        let used: u16 = 1 + cols.iter().map(|c| c.width()).sum::<u16>();
        let left = width.saturating_sub(used);
        if left >= NAME_W {
            return (cols, left);
        }
        match drops.next() {
            Some(d) => cols.retain(|c| c != d),
            None => return (cols, left),
        }
    }
}

// ---------------------------------------------------------------------------
// The night
// ---------------------------------------------------------------------------

/// What the view wants read. Its command asks, and hands the answer back as an event.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Want {
    /// A game's own read, by its place in the night.
    Detail(usize),
    Plays(usize),
    /// Who may miss a game to come, by side (0 away, 1 home).
    Out(usize, usize),
    Player(i64),
    /// The night's games once more: nothing pushes their scores.
    Night,
    /// Ask again (`detail` or `plays` of a game) in this many ms.
    Again(&'static str, usize, u32),
    /// A `_tick` in this many ms.
    Tick(u32),
    /// Another game is on screen: its name for the pane's head.
    Title(String),
}

/// One read of a game: whether it is out, wanted again once it is back, and how the last one went.
#[derive(Debug, Clone, Default)]
struct Reading {
    out: bool,
    again: bool,
    done: bool,
    failed: Option<String>,
    fails: u32,
}

impl Reading {
    /// Whether to ask now: a read that is out is asked again when it is back.
    fn ask(&mut self) -> bool {
        if self.out {
            self.again = true;
            return false;
        }
        self.out = true;
        true
    }

    /// It came back; whether it was wanted again meanwhile.
    fn back(&mut self) -> bool {
        self.out = false;
        self.done = true;
        self.failed = None;
        self.fails = 0;
        std::mem::take(&mut self.again)
    }

    /// It failed: how long until it is tried again, a few times and ever later.
    fn failed(&mut self, why: String) -> Option<u32> {
        self.out = false;
        self.again = false;
        self.failed = Some(why);
        self.fails += 1;
        (self.fails <= RETRIES).then(|| RETRY_MS << (self.fails - 1))
    }
}

/// A game, and what is held of it.
#[derive(Debug, Clone, Default)]
struct Held {
    game: Game,
    detail: Option<Detail>,
    detail_read: Reading,
    /// When its own read was last asked for, and the period it was in.
    asked: Option<(i64, Option<i64>)>,
    /// The lines, by player.
    lines: HashMap<i64, BoxLine>,
    /// What the sheet said of its lines since the stream came up: newer than a read that left
    /// before it.
    pushed: HashMap<i64, BoxLine>,
    /// Where it stood at each push after its own read's last moment.
    moments: Vec<Moment>,
    /// What the last push that changed a line changed.
    changed: HashSet<(i64, Col)>,
    plays: Plays,
    plays_read: Reading,
    /// Changes to the plays that wait for the read that is out.
    waiting: Vec<Change>,
    /// The stream dropped since its plays were read, so some may be missing.
    stale: bool,
    /// Who may miss it, each side's, before the tip.
    out: [Out; 2],
}

/// Who may miss a game to come.
#[derive(Debug, Clone, Default)]
enum Out {
    #[default]
    Unasked,
    Reading,
    /// Said the day of the game: until then a team's next game is another one.
    Unsaid,
    Said(Vec<Hurt>),
}

impl Out {
    fn men(&self) -> &[Hurt] {
        match self {
            Out::Said(men) => men,
            _ => &[],
        }
    }
}

fn stage(status: &str) -> u8 {
    match status {
        "final" => 3,
        "in_progress" => 2,
        _ => 1,
    }
}

impl Held {
    fn live(&self) -> bool {
        self.game.status == "in_progress"
    }

    fn over(&self) -> bool {
        self.game.status == "final"
    }

    /// Whether what was read of it is from after its end.
    fn ended(&self) -> bool {
        let last = |d: &Detail| d.game.status == "final";
        self.detail.as_ref().is_some_and(last)
    }

    fn to_tip(&self) -> bool {
        !self.live() && !self.over()
    }

    fn team(&self, side: usize) -> &str {
        [&self.game.away_team, &self.game.home_team][side]
    }

    fn score(&self, side: usize) -> i64 {
        [self.game.away_score, self.game.home_score][side].unwrap_or(0)
    }

    /// Where a push (or a read) says it stands. A game never goes back to an earlier stage.
    fn stands(&mut self, m: &Moment) {
        let status = match m.game_status {
            3 => "final",
            2 => "in_progress",
            _ => "scheduled",
        };
        if stage(status) < stage(&self.game.status) || status == "scheduled" {
            return;
        }
        let g = &mut self.game;
        g.status = status.into();
        g.away_score = Some(m.away_score);
        g.home_score = Some(m.home_score);
        g.period = Some(m.period).filter(|p| *p > 0);
        g.game_clock = m.game_clock.clone().filter(|c| !c.is_empty());
    }

    /// Keeps a pushed moment for the margin: one that says what the last one did only moves the
    /// end of the line, as in the game's own read.
    fn moment(&mut self, m: &Moment) {
        let read = self.detail.as_ref().map_or(&[][..], |d| &d.score_history);
        if m.game_status < 2 || read.last().is_some_and(|l| m.at() <= l.at()) {
            return;
        }
        let same = |a: &Moment| (a.away_score, a.home_score) == (m.away_score, m.home_score);
        let n = self.moments.len();
        if n >= 2 && same(&self.moments[n - 1]) && same(&self.moments[n - 2]) {
            self.moments.pop();
        }
        self.moments.push(m.clone());
    }

    /// The game's own read, with what was pushed since the stream came up over it.
    fn read(&mut self, d: Detail, pushing: bool) {
        let settled = d.lines_source.as_deref() == Some("settled");
        let had = self.game.clone();
        if stage(&d.game.status) >= stage(&had.status)
            && (!pushing || settled || had.period.is_none())
        {
            self.game = Game {
                game_id: had.game_id,
                ..d.game.clone()
            };
        } else {
            self.game.arena = d.game.arena.clone().or(had.arena);
        }
        self.lines = d.lines.iter().map(|l| (l.player_id, l.clone())).collect();
        if !settled {
            for l in self.pushed.clone().into_values() {
                self.line(l);
            }
        }
        let last = d.score_history.last().map_or(0, Moment::at);
        self.moments.retain(|m| m.at() > last);
        self.detail = Some(d);
    }

    /// One pushed line over the held one, which knows his team; what it changed of it.
    fn line(&mut self, mut l: BoxLine) -> Vec<Col> {
        let was = self.lines.get(&l.player_id);
        l.team = l.team.or_else(|| was.and_then(|w| w.team.clone()));
        let changed = match was {
            Some(w) => COLS[1..]
                .iter()
                .copied()
                .filter(|c| c.text(w) != c.text(&l))
                .collect(),
            None => COLS[1..].to_vec(),
        };
        self.lines.insert(l.player_id, l);
        changed
    }

    /// The team a line is on: its own word, else the plays'.
    fn plays_for<'a>(&'a self, l: &'a BoxLine) -> Option<&'a str> {
        l.team.as_deref().or_else(|| {
            let p = self.plays.plays.iter().rev();
            p.filter(|p| p.player_id == Some(l.player_id))
                .find_map(|p| p.team.as_deref())
        })
    }

    /// What each side scored in each period, away then home: the read's, with the period that is on
    /// made up from the score as it stands.
    fn periods(&self) -> Option<[Vec<i64>; 2]> {
        let d = self.detail.as_ref()?;
        if d.away_periods.is_empty() || d.home_periods.is_empty() {
            return None;
        }
        let mut sides = [d.away_periods.clone(), d.home_periods.clone()];
        let on = self.game.period.unwrap_or(0).max(0) as usize;
        for (side, p) in sides.iter_mut().enumerate() {
            if self.live() && on > 0 {
                p.resize(on.max(p.len()), 0);
                let before: i64 = p[..on - 1].iter().sum();
                p[on - 1] = (self.score(side) - before).max(0);
            }
        }
        Some(sides)
    }

    /// The moments the margin is drawn from.
    fn history(&self) -> Vec<&Moment> {
        let read = self.detail.iter().flat_map(|d| &d.score_history);
        read.chain(&self.moments)
            .filter(|m| m.game_status >= 2)
            .collect()
    }

    /// "Q3 7:23", "Half", "Final/OT", or its tip in the viewer's clock.
    fn status(&self, look: &Look) -> String {
        status_text(&self.game, look)
    }

    /// "SAS at DAL"
    fn name(&self) -> String {
        format!("{} at {}", self.game.away_team, self.game.home_team)
    }
}

fn status_text(g: &Game, look: &Look) -> String {
    match g.status.as_str() {
        "final" => match g.period {
            Some(p) if p > 4 => format!("Final/{}", period_name(p)),
            _ => "Final".into(),
        },
        "in_progress" => moment_text(g.period.unwrap_or(0), g.game_clock.as_deref()),
        _ => look.tip(g).unwrap_or_else(|| "to tip".into()),
    }
}

/// "Q3 7:23", "Half", "End Q1".
fn moment_text(period: i64, clock: Option<&str>) -> String {
    let clock = clock.map(clock_text).unwrap_or_default();
    match (period, clock.as_str()) {
        (..=0, _) => "Live".into(),
        (2, "0:00") => "Half".into(),
        (p, "0:00") => format!("End {}", period_name(p)),
        (p, "") => period_name(p),
        (p, c) => format!("{} {c}", period_name(p)),
    }
}

// ---------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Away,
    Home,
    Plays,
    Margin,
}

const PANES: [Pane; 4] = [Pane::Away, Pane::Home, Pane::Plays, Pane::Margin];

impl Pane {
    fn bit(self) -> u8 {
        1 << PANES.iter().position(|p| *p == self).unwrap_or(0)
    }

    fn side(self) -> Option<usize> {
        match self {
            Pane::Away => Some(0),
            Pane::Home => Some(1),
            _ => None,
        }
    }
}

/// The stream of the night's pushes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wire {
    /// None is held: the night is over, or not tonight.
    None,
    /// It isn't up yet, or dropped and is asked for again.
    Away,
    Up,
    /// It ended by itself, or can't be held: the games are read on a timer.
    Ended,
}

/// Whose plays are listed.
#[derive(Debug, Clone, PartialEq)]
enum Who {
    All,
    Team(usize),
    Whose(Side),
    Player(i64, String),
}

pub(super) struct GameView {
    date: String,
    night: Vec<Held>,
    at: usize,
    wire: Wire,
    ticking: bool,
    /// The players who stand out: your matchup's, or the one it was asked for.
    people: People,
    look: Look,
    focus: Pane,
    sort: Col,
    /// Sorted the other way round: the fewest first, or Z to A.
    turned: bool,
    /// The player each box's cursor is on (None: the first).
    on: [Option<i64>; 2],
    /// The kinds of play listed (none: every play), and whether their line is open to pick from.
    kinds: Vec<Kind>,
    picking: bool,
    who: Who,
    /// The play the cursor is on (None: the newest, whichever it is).
    play: Option<i64>,
    /// The first play on screen, by its place in the game, as last drawn (None: the newest).
    top: Cell<Option<i64>>,
    /// The panels on screen, as last drawn (a bit each, in the order of [`PANES`]).
    seen: Cell<u8>,
    /// The moment picked on the margin (None: the last).
    moment: Option<usize>,
    /// A player's season, over the game.
    over: Option<StatsView>,
    /// The player whose season is being read.
    opening: Option<(i64, String)>,
    /// What the last key couldn't do, until the next.
    said: Option<String>,
    /// The player the view was opened on, until his game's lines are read: he may not have played.
    named: Option<(i64, String)>,
    wants: Vec<Want>,
}

/// What a basket did to the game.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Swing {
    Lead,
    Tie,
}

/// A row of the plays' list, newest first.
enum Item {
    Period {
        n: i64,
        away: i64,
        home: i64,
    },
    Line {
        line: Box<Line>,
        /// Its (first) play.
        id: i64,
        position: i64,
        swing: Option<Swing>,
    },
}

impl GameView {
    /// A night's games with one on screen; `follow` when its stream is held.
    pub fn new(night: Night, at: usize, follow: bool, people: People, look: Look) -> GameView {
        let games = night.games.into_iter().map(|game| Held {
            game,
            ..Default::default()
        });
        let mut view = GameView {
            date: night.date,
            night: games.collect(),
            at,
            wire: if follow { Wire::Away } else { Wire::None },
            ticking: false,
            people,
            look,
            focus: Pane::Away,
            sort: Col::Fpts,
            turned: false,
            on: [None, None],
            kinds: vec![],
            picking: false,
            who: Who::All,
            play: None,
            top: Cell::new(None),
            seen: Cell::new(u8::MAX),
            moment: None,
            over: None,
            opening: None,
            said: None,
            named: None,
            wants: vec![],
        };
        view.turn_to(at);
        view.wants.retain(|w| !matches!(w, Want::Title(_)));
        view
    }

    /// Puts the cursor on a player, on his side of the game.
    pub fn point(&mut self, team: &str, id: i64, name: &str) {
        let side = usize::from(self.held().game.home_team == team);
        self.focus = [Pane::Away, Pane::Home][side];
        self.on[side] = Some(id);
        self.named = Some((id, name.to_string()));
    }

    pub fn wants(&mut self) -> Vec<Want> {
        std::mem::take(&mut self.wants)
    }

    fn held(&self) -> &Held {
        &self.night[self.at]
    }

    pub fn title(&self) -> String {
        self.held().name()
    }

    pub fn game(&self) -> &Game {
        &self.held().game
    }

    /// A game's date and id, for what is asked of it.
    pub fn named(&self, i: usize) -> (String, Option<String>) {
        let g = &self.night[i].game;
        (self.date.clone(), g.game_id.clone())
    }

    pub fn team(&self, i: usize, side: usize) -> String {
        self.night[i].team(side).to_string()
    }

    /// The score, or when it tips, for the line the view leaves in the terminal.
    pub fn status(&self) -> String {
        self.held().status(&self.look)
    }

    // ---- what is read ----

    fn read_detail(&mut self, i: usize) {
        let h = &mut self.night[i];
        if h.game.game_id.is_some() && h.detail_read.ask() {
            h.asked = Some((now(), h.game.period));
            self.wants.push(Want::Detail(i));
        }
    }

    fn read_plays(&mut self, i: usize) {
        let h = &mut self.night[i];
        if h.game.game_id.is_some() && h.plays_read.ask() {
            h.stale = false;
            self.wants.push(Want::Plays(i));
        }
    }

    /// Whether a game's own read is old enough to ask for again, now that something was pushed.
    fn due(&self, i: usize) -> bool {
        let h = &self.night[i];
        let Some((at, period)) = h.asked else {
            return true;
        };
        let strange = || h.lines.values().any(|l| h.plays_for(l).is_none());
        let age = now() - at;
        age >= FRESH_S || (age >= 5 && (period != h.game.period || strange()))
    }

    /// Puts a game on screen, and asks for what isn't held of it.
    fn turn_to(&mut self, i: usize) {
        self.at = i;
        self.on = [None, None];
        self.play = None;
        self.top.set(None);
        self.moment = None;
        if matches!(self.who, Who::Team(_) | Who::Player(..)) {
            self.who = Who::All;
        }
        self.wants.push(Want::Title(self.title()));
        let h = &self.night[i];
        let (tipped, over) = (!h.to_tip(), h.over());
        // One that ended while another was on screen still holds its read from before the end.
        let old = if over { !h.ended() } else { self.due(i) };
        if h.detail.is_none() || old {
            self.read_detail(i);
        }
        let h = &self.night[i];
        if tipped && (!h.plays_read.done || h.stale) {
            self.read_plays(i);
        }
        if !tipped {
            for side in 0..2 {
                let h = &mut self.night[i];
                if h.game.game_id.is_some() && !matches!(h.out[side], Out::Said(_)) {
                    h.out[side] = Out::Reading;
                    self.wants.push(Want::Out(i, side));
                }
            }
        }
    }

    /// Reads the game on screen while nothing is pushed: once now, and again on a timer.
    fn tick(&mut self) {
        let waits = self.night.iter().any(|h| !h.over());
        if self.ticking || !waits || !matches!(self.wire, Wire::Away | Wire::Ended) {
            return;
        }
        self.ticking = true;
        self.wants.push(Want::Tick(TICK_MS));
    }

    /// An answer, or a push.
    pub fn event(&mut self, e: &Value) {
        let game = || {
            let id = e["game"].as_str()?;
            let is = |h: &Held| h.game.game_id.as_deref() == Some(id);
            self.night.iter().position(is)
        };
        let why = || e["message"].as_str().map(str::to_string);
        match e["event"].as_str().unwrap_or("") {
            "_up" => {
                self.wire = Wire::Up;
                // Nothing says what was pushed while it was away.
                for h in &mut self.night {
                    h.stale = h.plays_read.done || h.plays_read.out;
                }
                self.catch_up();
            }
            "_lost" => {
                self.wire = Wire::Away;
                for h in &mut self.night {
                    h.pushed.clear();
                }
                self.tick();
            }
            "_ended" if self.wire != Wire::None => {
                self.wire = Wire::Ended;
                self.catch_up();
                self.tick();
            }
            "_tick" => {
                self.ticking = false;
                if self.wire != Wire::Up {
                    self.wants.push(Want::Night);
                    self.catch_up();
                    self.tick();
                }
            }
            "_night" => {
                let read = serde_json::from_value::<Night>(e["data"].clone());
                for g in read.map(|n| n.games).unwrap_or_default() {
                    let is = |h: &&mut Held| h.game.game_id == g.game_id;
                    if let Some(h) = self.night.iter_mut().find(is) {
                        if self.wire != Wire::Up && stage(&g.status) >= stage(&h.game.status) {
                            let arena = g.arena.clone().or(h.game.arena.take());
                            h.game = Game { arena, ..g };
                        }
                    }
                }
            }
            "snapshot" | "lines" | "final" => {
                if let Ok(sheet) = serde_json::from_value::<Sheet>(e["data"].clone()) {
                    self.sheet(sheet, e["event"] == "final");
                }
            }
            "plays" => {
                if let Ok(change) = serde_json::from_value::<Change>(e["data"].clone()) {
                    self.change(change);
                }
            }
            "_detail" => {
                let Some(i) = game() else { return };
                match (why(), serde_json::from_value::<Detail>(e["data"].clone())) {
                    (None, Ok(d)) => {
                        let pushing = self.wire == Wire::Up;
                        let h = &mut self.night[i];
                        h.read(d, pushing);
                        let (over, on) = (h.over(), i == self.at);
                        if h.detail_read.back() {
                            self.read_detail(i);
                        }
                        if let Some((id, name)) = self.named.take_if(|_| on) {
                            if over && !self.night[i].lines.contains_key(&id) {
                                self.said = Some(format!("{name} didn't play"));
                            }
                        }
                    }
                    (why, d) => {
                        let why = why.or(d.err().map(|e| format!("the answer didn't read: {e}")));
                        let h = &mut self.night[i];
                        if let Some(ms) = h.detail_read.failed(why.unwrap_or_default()) {
                            self.wants.push(Want::Again("detail", i, ms));
                        }
                    }
                }
            }
            "_plays" => {
                let Some(i) = game() else { return };
                let read = why().map_or_else(
                    || Ok(serde_json::from_value::<Plays>(e["data"].clone()).unwrap_or_default()),
                    Err,
                );
                self.plays(i, read);
            }
            "_again" => {
                let Some(i) = game() else { return };
                if e["what"] == "plays" {
                    self.read_plays(i);
                } else {
                    self.read_detail(i);
                }
            }
            "_out" => {
                let Some(i) = game() else { return };
                let side = usize::from(e["side"] == 1);
                let h = &mut self.night[i];
                let read =
                    serde_json::from_value::<Upcoming>(e["data"].clone()).unwrap_or_default();
                // A team's next game may be another one: tomorrow's, from a game two nights away.
                h.out[side] = if why().is_none() && read.game_id == h.game.game_id {
                    Out::Said(read.injured_players)
                } else {
                    Out::Unsaid
                };
            }
            "_player" => {
                let id = e["id"].as_i64();
                let Some((_, name)) = self.opening.take_if(|(i, _)| Some(*i) == id) else {
                    return;
                };
                match (
                    why(),
                    serde_json::from_value::<PlayerStats>(e["data"].clone()),
                ) {
                    (None, Ok(stats)) => {
                        self.over = Some(StatsView::new(ViewInput { stats, pos: None }));
                    }
                    (Some(why), _) => self.said = Some(why),
                    (None, Err(_)) => self.said = Some(format!("no stats stored for {name}")),
                }
            }
            _ => {}
        }
        if self.night[self.at].to_tip() {
            return;
        }
        // It tipped while it was on screen.
        if !self.night[self.at].plays_read.done && !self.night[self.at].plays_read.out {
            let h = &self.night[self.at];
            if h.plays_read.failed.is_none() {
                self.read_plays(self.at);
            }
        }
    }

    /// Reads the game on screen again, where it can have changed.
    fn catch_up(&mut self) {
        let i = self.at;
        let h = &self.night[i];
        if h.over() && h.ended() && h.plays.r#final {
            return;
        }
        // One just asked for is as new as this: the sheet brings the rest.
        if self.night[i].asked.is_none_or(|(at, _)| now() - at >= 5) {
            self.read_detail(i);
        }
        if !self.night[i].to_tip() {
            self.read_plays(i);
        }
    }

    /// The sheet, or what changed of it, over the night's games.
    fn sheet(&mut self, sheet: Sheet, last: bool) {
        if sheet.game_date != self.date {
            return;
        }
        for g in &sheet.games {
            let is = |h: &&mut Held| h.game.game_id.as_ref() == Some(&g.game_id);
            if let Some(h) = self.night.iter_mut().find(is) {
                h.stands(&g.now);
                h.moment(&g.now);
            }
        }
        let mut changed: HashMap<usize, HashSet<(i64, Col)>> = HashMap::new();
        // A game's first lines are what it stands at, not a change.
        let first: Vec<bool> = self.night.iter().map(|h| h.lines.is_empty()).collect();
        for l in sheet.lines {
            let is = |h: &Held| h.game.game_id == l.game_id;
            let Some(i) = self.night.iter().position(is) else {
                continue;
            };
            let h = &mut self.night[i];
            h.pushed.insert(l.player_id, l.clone());
            let settled = |d: &Detail| d.lines_source.as_deref() == Some("settled");
            if h.detail.as_ref().is_some_and(settled) {
                continue;
            }
            let id = l.player_id;
            let cols = h.line(l);
            if !first[i] {
                let cols = cols.into_iter().map(|c| (id, c));
                changed.entry(i).or_default().extend(cols);
            }
        }
        for (i, c) in changed {
            if !c.is_empty() {
                self.night[i].changed = c;
            }
        }
        let i = self.at;
        let touched = |g: &SheetGame| self.night[i].game.game_id.as_ref() == Some(&g.game_id);
        let ended = last && sheet.games.iter().any(touched);
        if ended {
            self.night[i].changed.clear();
        }
        let live = self.night[i].live();
        if ended || (live && self.due(i)) {
            self.read_detail(i);
        }
    }

    /// A pushed change to a game's plays. A game never put on screen is read when it is.
    fn change(&mut self, change: Change) {
        let is = |h: &Held| h.game.game_id.as_ref() == Some(&change.game_id);
        let Some(i) = self.night.iter().position(is) else {
            return;
        };
        let h = &mut self.night[i];
        if h.plays_read.out {
            return h.waiting.push(change);
        }
        if !h.plays_read.done {
            return;
        }
        match lay(&h.plays, &change) {
            Laid::Held => {}
            Laid::Next(plays) => h.plays = plays,
            Laid::Missed if i == self.at => {
                h.waiting.push(change);
                self.read_plays(i);
            }
            Laid::Missed => h.stale = true,
        }
    }

    /// A read of the plays came back, with the changes that waited for it.
    fn plays(&mut self, i: usize, read: Result<Plays, String>) {
        let h = &mut self.night[i];
        let mut again = false;
        match read {
            Ok(read) => {
                again = h.plays_read.back();
                if read.rev >= h.plays.rev {
                    h.plays = read;
                }
            }
            Err(why) => {
                if let Some(ms) = h.plays_read.failed(why) {
                    self.wants.push(Want::Again("plays", i, ms));
                }
            }
        }
        let h = &mut self.night[i];
        for change in std::mem::take(&mut h.waiting) {
            if let Laid::Next(plays) = lay(&h.plays, &change) {
                h.plays = plays;
            }
        }
        if again {
            self.read_plays(i);
        }
    }

    // ---- what is listed ----

    /// A side's lines, in the order they are sorted.
    fn side(&self, side: usize) -> Vec<&BoxLine> {
        let h = self.held();
        let team = h.team(side);
        let mine = |l: &&BoxLine| h.plays_for(l) == Some(team);
        let mut lines: Vec<&BoxLine> = h.lines.values().filter(mine).collect();
        lines.sort_by(|a, b| match self.sort {
            Col::Name => a.player_name.cmp(&b.player_name),
            c => c.most(a, b),
        });
        if self.turned {
            lines.reverse();
        }
        lines
    }

    /// Who a side's box lists: its lines, or before the tip who may miss the game.
    fn men(&self, side: usize) -> Vec<(i64, String)> {
        let h = self.held();
        if h.to_tip() {
            let out = h.out[side].men().iter();
            return out.map(|p| (p.player_id, p.name.clone())).collect();
        }
        let lines = self.side(side).into_iter();
        lines
            .map(|l| (l.player_id, l.player_name.clone()))
            .collect()
    }

    /// Where a box's cursor is.
    fn row(&self, side: usize, men: &[(i64, String)]) -> usize {
        self.on[side]
            .and_then(|id| men.iter().position(|m| m.0 == id))
            .unwrap_or(0)
    }

    /// Which plays are listed; `kinds` of whoever is picked.
    fn keep(&self, kinds: Vec<Kind>) -> Keep {
        let people: People = match &self.who {
            Who::Player(id, name) => {
                let person = Person {
                    name: name.clone(),
                    side: Side::Asked,
                };
                [(*id, person)].into()
            }
            Who::Whose(side) => {
                let of = self.people.iter().filter(|(_, m)| m.side == *side);
                of.map(|(id, m)| (*id, m.clone())).collect()
            }
            _ => People::new(),
        };
        Keep {
            kinds,
            team: match self.who {
                Who::Team(side) => Some(self.held().team(side).into()),
                _ => None,
            },
            theirs_only: matches!(self.who, Who::Whose(_) | Who::Player(..)),
            people,
        }
    }

    /// The plays listed, newest first, under their periods. A period's points, and who a basket put
    /// in front, are told from every play, listed or not.
    fn items(&self) -> Vec<Item> {
        let all = &self.held().plays.plays;
        let mut swings: HashMap<i64, Swing> = HashMap::new();
        let mut periods: Vec<(i64, i64, i64)> = vec![];
        let (mut away, mut home, mut leader) = (0, 0, 0);
        for p in all {
            if periods.last().is_none_or(|l| l.0 != p.period) {
                periods.push((p.period, 0, 0));
            }
            let at = periods.last_mut().expect("the period just pushed");
            at.1 += p.away_score - away;
            at.2 += p.home_score - home;
            (away, home) = (p.away_score, p.home_score);
            let ahead = (away - home).signum();
            if p.points > 0 {
                if ahead == 0 {
                    swings.insert(p.play_id, Swing::Tie);
                } else if leader != 0 && ahead != leader {
                    swings.insert(p.play_id, Swing::Lead);
                }
            }
            // A tie keeps who was last in front.
            if ahead != 0 {
                leader = ahead;
            }
        }
        let keep = self.keep(self.kinds.clone());
        let kept = all.iter().filter(|p| keep.takes(p));
        let lines = lines_of(0, false, kept.map(|p| (p.clone(), false)).collect());
        let mut items: Vec<Item> = vec![];
        let mut under = None;
        for line in lines.into_iter().rev() {
            let first = match &line {
                Line::Play { play, .. } => play,
                Line::Subs { plays, .. } => &plays[0],
                _ => continue,
            };
            let (id, position, period) = (first.play_id, first.position, first.period);
            if under != Some(period) {
                under = Some(period);
                let of = periods.iter().find(|p| p.0 == period);
                let (n, away, home) = of.copied().unwrap_or((period, 0, 0));
                items.push(Item::Period { n, away, home });
            }
            let swing = swings.get(&id).copied();
            items.push(Item::Line {
                line: Box::new(line),
                id,
                position,
                swing,
            });
        }
        items
    }

    // ---- keys ----

    fn cycle(&mut self, back: bool) {
        let i = PANES.iter().position(|p| *p == self.focus).unwrap_or(0);
        let n = PANES.len();
        self.focus = PANES[(i + if back { n - 1 } else { 1 }) % n];
    }

    /// ↑ and ↓ in a box: `by` players down, or to its first or last.
    fn walk_men(&mut self, side: usize, by: isize) {
        let men = self.men(side);
        if men.is_empty() {
            return;
        }
        let to = self.row(side, &men).saturating_add_signed(by);
        self.on[side] = Some(men[to.min(men.len() - 1)].0);
    }

    /// The same among the plays. At the newest the cursor stays with whichever is newest.
    fn walk_plays(&mut self, by: isize) {
        let ids: Vec<i64> = self
            .items()
            .iter()
            .filter_map(|i| match i {
                Item::Line { id, .. } => Some(*id),
                Item::Period { .. } => None,
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        let at = self.play.and_then(|p| ids.iter().position(|id| *id == p));
        let to = at.unwrap_or(0).saturating_add_signed(by).min(ids.len() - 1);
        self.play = (to > 0).then(|| ids[to]);
    }

    fn walk_moments(&mut self, by: isize) {
        let last = self.held().history().len().saturating_sub(1);
        let to = self.moment.unwrap_or(last).min(last);
        let to = to.saturating_add_signed(by).min(last);
        self.moment = (to < last).then_some(to);
    }

    /// Sorts by the next column, or the one before; a column starts with the most first.
    fn sort_by(&mut self, back: bool) {
        let i = COLS.iter().position(|c| *c == self.sort).unwrap_or(0);
        let n = COLS.len();
        self.sort = COLS[(i + if back { n - 1 } else { 1 }) % n];
        self.turned = false;
        self.on = [None, None];
    }

    /// The player the cursor is on: a box's, or whose play it is.
    fn man(&self) -> Option<(i64, String)> {
        if let Some(side) = self.focus.side() {
            let men = self.men(side);
            return men.get(self.row(side, &men)).cloned();
        }
        if self.focus != Pane::Plays {
            return None;
        }
        let items = self.items();
        let mut lines = items.iter().filter_map(|i| match i {
            Item::Line { line, id, .. } => Some((&**line, *id)),
            Item::Period { .. } => None,
        });
        let (line, _) = lines.find(|(_, id)| self.play.is_none_or(|p| p == *id))?;
        let p = match line {
            Line::Play { play, .. } => play,
            Line::Subs { plays, .. } => &plays[0],
            _ => return None,
        };
        let id = p.player_id?;
        // The box has his whole name.
        let whole = self.held().lines.get(&id).map(|l| l.player_name.clone());
        Some((id, whole.or(p.player.clone())?))
    }

    /// The next of whose plays are listed: everyone's, a side's, then your players' or theirs.
    fn next_who(&mut self) {
        let any = |side: Side| self.people.values().any(|m| m.side == side);
        let mut all = vec![Who::All, Who::Team(0), Who::Team(1)];
        for side in [Side::Yours, Side::Theirs] {
            if any(side) {
                all.push(Who::Whose(side));
            }
        }
        let i = all.iter().position(|w| *w == self.who);
        self.who = all[i.map_or(0, |i| (i + 1) % all.len())].clone();
        self.listed_anew();
    }

    /// Other plays are listed: from the newest, and where they can be seen.
    fn listed_anew(&mut self) {
        self.play = None;
        self.top.set(None);
        self.show_plays();
    }

    fn show_plays(&mut self) {
        if self.seen.get() & Pane::Plays.bit() == 0 {
            self.focus = Pane::Plays;
        }
    }

    fn game_by(&mut self, back: bool) {
        let n = self.night.len();
        if n > 1 {
            self.turn_to((self.at + if back { n - 1 } else { 1 }) % n);
        }
    }

    fn pressed(&mut self, key: Key) -> Flow {
        self.said = None;
        let far = isize::MAX;
        let page = 10;
        let list = |v: &mut GameView, by: isize| match v.focus {
            Pane::Away => v.walk_men(0, by),
            Pane::Home => v.walk_men(1, by),
            Pane::Plays => v.walk_plays(by),
            Pane::Margin => {}
        };
        match key {
            Key::Char('q') => return Flow::Quit,
            Key::Esc if !self.picking => return Flow::Quit,
            Key::Tab => self.cycle(false),
            Key::BackTab => self.cycle(true),
            Key::Char('[') => self.game_by(true),
            Key::Char(']') => self.game_by(false),
            Key::Up | Key::Char('k') => list(self, -1),
            Key::Down | Key::Char('j') => list(self, 1),
            Key::Char('u') => list(self, -page),
            Key::Char('d') => list(self, page),
            Key::Home | Key::Char('g') if self.focus == Pane::Margin => self.walk_moments(-far),
            Key::End | Key::Char('G') if self.focus == Pane::Margin => self.walk_moments(far),
            Key::Home | Key::Char('g') => list(self, -far),
            Key::End | Key::Char('G') => list(self, far),
            Key::Left | Key::Right | Key::Char('h' | 'l') => {
                let back = matches!(key, Key::Left | Key::Char('h'));
                match self.focus {
                    Pane::Margin => self.walk_moments(if back { -1 } else { 1 }),
                    Pane::Away | Pane::Home => self.sort_by(back),
                    Pane::Plays => {}
                }
            }
            Key::Char('r') if self.focus.side().is_some() => {
                self.turned = !self.turned;
                self.on = [None, None];
            }
            Key::Char('f') => {
                self.picking = !self.picking;
                self.focus = Pane::Plays;
            }
            Key::Esc => self.picking = false,
            Key::Char('0') => {
                self.kinds.clear();
                self.listed_anew();
            }
            Key::Char(c @ '1'..='9') => {
                let picked = Kind::ALL[c as usize - '1' as usize];
                let is = |k: &Kind| self.kinds.contains(k) != (*k == picked);
                self.kinds = Kind::ALL.into_iter().filter(is).collect();
                self.picking = true;
                self.listed_anew();
            }
            Key::Char('t') => self.next_who(),
            Key::Char('p') => {
                let him = self.man();
                let already = |id: i64| matches!(self.who, Who::Player(p, _) if p == id);
                self.who = match him {
                    Some((id, name)) if !already(id) => Who::Player(id, name),
                    _ => Who::All,
                };
                self.listed_anew();
            }
            Key::Enter => {
                if let Some((id, name)) = self.man() {
                    self.opening = Some((id, name));
                    self.wants.push(Want::Player(id));
                }
            }
            Key::Char(_) => {}
        }
        Flow::Go
    }
}

impl Screen for GameView {
    fn key(&mut self, key: Key) -> Flow {
        // His season has the screen until it is closed, back to the game.
        if let Some(over) = &mut self.over {
            if over.key(key) == Flow::Quit {
                self.over = None;
            }
            return Flow::Go;
        }
        if self.opening.is_some() && key == Key::Esc {
            self.opening = None;
            return Flow::Go;
        }
        self.pressed(key)
    }

    fn asks(&self) -> bool {
        !self.wants.is_empty()
    }

    fn draw(&self, f: &mut Frame) {
        if let Some(over) = &self.over {
            return over.draw(f);
        }
        if too_small(f) {
            return;
        }
        let area = f.area();
        let strip = u16::from(self.night.len() > 1 && area.height >= 16);
        let head = if area.height >= 20 { 3 } else { 1 };
        let panes = self.place(Rect {
            height: area.height - strip - head - 1,
            ..area
        });
        // Panels that don't fit are a key away: say which there are.
        let tabs = u16::from(panes.len() < PANES.len());
        let [strip, head, tabs, body, keys] = Layout::vertical([
            Constraint::Length(strip),
            Constraint::Length(head),
            Constraint::Length(tabs),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);
        self.draw_strip(f, strip);
        if head.height == 3 {
            self.draw_board(f, head);
        } else {
            self.draw_head(f, head);
        }
        self.draw_tabs(f, tabs);
        let mut seen = 0;
        for (pane, area) in self.place(body) {
            seen |= pane.bit();
            match pane {
                Pane::Away => self.draw_box(f, area, 0),
                Pane::Home => self.draw_box(f, area, 1),
                Pane::Plays => self.draw_plays(f, area),
                Pane::Margin => self.draw_margin(f, area),
            }
        }
        self.seen.set(seen);
        self.draw_keys(f, keys);
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

/// Both boxes side by side need this many columns, and the plays beside them this many.
const TWO_BOXES: u16 = 110;
const THREE_ACROSS: u16 = 172;
/// Rows the plays, and the margin, are worth drawing in.
const PLAYS_ROWS: u16 = 8;
const MARGIN_ROWS: u16 = 9;

impl GameView {
    /// Where each panel goes. Those that don't fit aren't there; the one the keys go to always is.
    fn place(&self, body: Rect) -> Vec<(Pane, Rect)> {
        let (w, h) = (body.width, body.height);
        // A box is its men, their total, its head and its border.
        let need = |side: usize| (self.men(side).len() as u16 + 4).max(8);
        let boxes = need(0).max(need(1));
        let lower = matches!(self.focus, Pane::Plays | Pane::Margin);
        let both = |area: Rect| {
            let halves: [Rect; 2] =
                Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).areas(area);
            [(Pane::Away, halves[0]), (Pane::Home, halves[1])]
        };
        if w >= THREE_ACROSS {
            let side = (w * 7 / 25).clamp(50, 76);
            let [left, side] =
                Layout::horizontal([Constraint::Fill(1), Constraint::Length(side)]).areas(body);
            // The margin under the boxes, as wide as both, where there is room for it.
            let under = h >= boxes + MARGIN_ROWS;
            let low = if under { h - boxes } else { 0 };
            let [top, low] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(low)]).areas(left);
            let mut panes = both(top).to_vec();
            if under {
                panes.extend([(Pane::Plays, side), (Pane::Margin, low)]);
            } else {
                panes.extend(self.stack(side));
            }
            return panes;
        }
        if w >= TWO_BOXES {
            let under = |area: Rect| {
                let halves: [Rect; 2] =
                    Layout::horizontal([Constraint::Fill(3), Constraint::Fill(2)]).areas(area);
                [(Pane::Plays, halves[0]), (Pane::Margin, halves[1])]
            };
            if h >= 8 + MARGIN_ROWS + 3 {
                let top = boxes.min(h - MARGIN_ROWS.max(h * 2 / 5));
                let [top, rest] =
                    Layout::vertical([Constraint::Length(top), Constraint::Fill(1)]).areas(body);
                return [both(top), under(rest)].concat();
            }
            return if lower { under(body) } else { both(body) }.to_vec();
        }
        // One panel under another, as many as there is room for.
        if h >= need(0) + need(1) + PLAYS_ROWS {
            let [away, home, rest] = Layout::vertical([
                Constraint::Length(need(0)),
                Constraint::Length(need(1)),
                Constraint::Fill(1),
            ])
            .areas(body);
            let mut panes = vec![(Pane::Away, away), (Pane::Home, home)];
            panes.extend(self.stack(rest));
            return panes;
        }
        let one = if lower { Pane::Away } else { self.focus };
        let rows = need(one.side().unwrap_or(0));
        if !lower && h >= rows + PLAYS_ROWS {
            let [top, rest] =
                Layout::vertical([Constraint::Length(rows), Constraint::Fill(1)]).areas(body);
            return vec![(one, top), (Pane::Plays, rest)];
        }
        if lower && h >= PLAYS_ROWS + MARGIN_ROWS {
            return self.stack(body);
        }
        vec![(self.focus, body)]
    }

    /// The margin over the plays, or in fewer rows the one the keys go to.
    fn stack(&self, area: Rect) -> Vec<(Pane, Rect)> {
        if area.height >= MARGIN_ROWS + PLAYS_ROWS {
            let rows = (area.height / 3).clamp(MARGIN_ROWS, 14);
            let [margin, plays] =
                Layout::vertical([Constraint::Length(rows), Constraint::Fill(1)]).areas(area);
            return vec![(Pane::Margin, margin), (Pane::Plays, plays)];
        }
        let one = if self.focus == Pane::Margin {
            Pane::Margin
        } else {
            Pane::Plays
        };
        vec![(one, area)]
    }

    /// A panel's frame: the one the keys go to is lit.
    fn frame(
        &self,
        pane: Pane,
        title: Vec<Span<'static>>,
        right: Vec<Span<'static>>,
        w: u16,
    ) -> Block<'static> {
        let edge = if self.focus == pane { ACCENT } else { MUTED };
        let mut left = vec![Span::raw(" ")];
        left.extend(title);
        left.push(Span::raw(" "));
        // What goes on the right gives way on a narrow panel.
        let wide = |s: &[Span]| s.iter().map(Span::width).sum::<usize>();
        let fits = wide(&left) + wide(&right) + 6 <= w as usize;
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(edge))
            .title(Row::from(left));
        if right.is_empty() || !fits {
            return block;
        }
        let mut end = vec![Span::raw(" ")];
        end.extend(right);
        end.push(Span::raw(" "));
        block.title(Row::from(end).alignment(Alignment::Right))
    }

    /// The night's games in a line, the one on screen lit; as many around it as fit.
    fn draw_strip(&self, f: &mut Frame, area: Rect) {
        if area.height == 0 {
            return;
        }
        let of = |i: usize| -> Vec<Span<'static>> {
            let h = &self.night[i];
            let on = i == self.at;
            let name = if on {
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(SOFT)
            };
            let teams = if h.to_tip() {
                format!("{} {}", h.team(0), h.team(1))
            } else {
                format!("{} {} {} {}", h.team(0), h.score(0), h.team(1), h.score(1))
            };
            let when = if h.live() {
                Style::new().fg(UP)
            } else {
                Style::new().fg(MUTED)
            };
            let status = h.status(&self.look);
            // "7:30 PM CT" in a line of tips needs no zone.
            let status = match status.rsplit_once(' ') {
                Some((time, _)) if h.to_tip() && time.ends_with('M') => time.to_string(),
                _ => status,
            };
            vec![
                Span::styled(if on { " ▸" } else { "  " }, name),
                Span::styled(teams, name),
                Span::styled(format!(" {status} "), when),
            ]
        };
        let wide = |s: &[Span]| s.iter().map(Span::width).sum::<usize>();
        let all: Vec<Vec<Span>> = (0..self.night.len()).map(of).collect();
        let (mut from, mut to) = (self.at, self.at + 1);
        // "‹" and "›" where there are more.
        let room = area.width as usize - 2;
        let mut used = wide(&all[self.at]);
        loop {
            let right = all.get(to).map(|s| wide(s) + 1);
            let left = from.checked_sub(1).map(|i| wide(&all[i]) + 1);
            if let Some(w) = right.filter(|w| used + w <= room) {
                used += w;
                to += 1;
            } else if let Some(w) = left.filter(|w| used + w <= room) {
                used += w;
                from -= 1;
            } else {
                break;
            }
        }
        let quiet = Style::new().fg(MUTED);
        let mut line = vec![Span::styled(if from > 0 { "‹" } else { " " }, quiet)];
        for (i, spans) in all.into_iter().enumerate().take(to).skip(from) {
            if i > from {
                line.push(Span::styled("│", quiet));
            }
            line.extend(spans);
        }
        if to < self.night.len() {
            line.push(Span::styled("›", quiet));
        }
        f.render_widget(Row::from(line), area);
    }

    /// Where the game stands: its clock (green while it runs), or Final.
    fn clock(&self) -> Vec<Span<'static>> {
        let h = self.held();
        let status = h.status(&self.look);
        if h.live() {
            let lit = Style::new().fg(UP).add_modifier(Modifier::BOLD);
            return vec![Span::styled("● ", lit), Span::styled(status, lit)];
        }
        let style = Style::new().fg(TEXT).add_modifier(Modifier::BOLD);
        vec![Span::styled(status, style)]
    }

    /// A side's score, or name: the one in front is lit.
    fn lit(&self, side: usize) -> Style {
        let h = self.held();
        if h.to_tip() || h.score(side) >= h.score(1 - side) {
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(SOFT)
        }
    }

    /// "SAS 72% to win", from the last moment that says.
    fn chance(&self, upto: Option<usize>) -> Option<String> {
        let h = self.held();
        let history = h.history();
        let last = history.len().checked_sub(1)?;
        let at = upto.unwrap_or(last).min(last);
        let m = history[at];
        if m.game_status >= 3 {
            let side = if m.margin() > 0 { 0 } else { 1 };
            return (m.margin() != 0).then(|| format!("{} won", h.team(side)));
        }
        let home = history[..=at]
            .iter()
            .rev()
            .find_map(|m| m.home_win_chance)?;
        Some(match self.favoured(home) {
            Some(who) => format!("{who} to win"),
            None => "even to win".into(),
        })
    }

    /// "SAS 72%", by the home side's chance; None when it is even.
    fn favoured(&self, home: f64) -> Option<String> {
        let h = self.held();
        let pct = (home.clamp(0.0, 1.0) * 100.0).round() as i64;
        match pct {
            50 => None,
            51.. => Some(format!("{} {pct}%", h.team(1))),
            _ => Some(format!("{} {}%", h.team(0), 100 - pct)),
        }
    }

    /// Where the chance to win started: a finished game's last is only its result.
    fn chance_at_tip(&self) -> Option<String> {
        let history = self.held().history();
        let first = history.iter().find(|m| m.home_win_chance.is_some())?;
        if first.period != 1 || first.game_status != 2 {
            return None;
        }
        let who = self.favoured(first.home_win_chance?);
        let when = if first.away_score + first.home_score == 0 {
            "at the tip".into()
        } else {
            format!(
                "at {}",
                moment_text(first.period, first.game_clock.as_deref())
            )
        };
        Some(format!("{} {when}", who.unwrap_or("even".into())))
    }

    fn margin_text(&self, v: i64) -> String {
        let h = self.held();
        match v {
            0 => "tied".into(),
            1.. => format!("{} +{v}", h.team(0)),
            _ => format!("{} +{}", h.team(1), -v),
        }
    }

    /// Where it is played, and the day.
    fn place_and_day(&self) -> String {
        let g = &self.held().game;
        let day = if self.wire == Wire::None {
            day_text(&self.date)
        } else {
            "tonight".into()
        };
        match g.arena.as_deref().filter(|a| !a.is_empty()) {
            Some(a) => format!("{a} · {day}"),
            None => day,
        }
    }

    /// The scoreboard: each side's points by period and in all, and how the game stands.
    fn draw_board(&self, f: &mut Frame, area: Rect) {
        let h = self.held();
        let rows: [Rect; 3] = Layout::vertical([Constraint::Length(1); 3]).areas(area);
        let quiet = Style::new().fg(MUTED);
        let names = [0, 1].map(|s| {
            let team = team_of(h.team(s));
            match team.filter(|_| area.width >= 90) {
                Some(t) => format!("{} {}", t.city, t.nick),
                None => team.map_or(String::new(), |t| t.nick.to_string()),
            }
        });
        let name_w = names.iter().map(|n| n.width()).max().unwrap_or(0).max(12);
        let mut head = vec![Span::raw(" ")];
        head.extend(self.clock());
        let mut lines = [head, vec![], vec![]];
        let used: usize = lines[0].iter().map(Span::width).sum();
        let periods = h.periods();
        // As many as were played, four at least.
        let played = |p: &[i64]| p.iter().rposition(|v| *v > 0).map_or(0, |i| i + 1);
        let n = periods
            .iter()
            .flatten()
            .map(|p| played(p))
            .max()
            .unwrap_or(0)
            .max(4);
        let begun = match h.live() {
            true => h.game.period.unwrap_or(0) as usize,
            false => n,
        };
        lines[0].push(Span::raw(" ".repeat((name_w + 6).saturating_sub(used))));
        for side in 0..2 {
            let lit = self.lit(side);
            lines[side + 1] = vec![
                Span::styled(format!(" {:<4}", h.team(side)), lit),
                Span::styled(format!("{:<name_w$} ", names[side]), Style::new().fg(SOFT)),
            ];
        }
        if !h.to_tip() {
            if let Some(p) = &periods {
                for i in 0..n {
                    let on = h.live() && i + 1 == begun;
                    let head = if i < 4 {
                        format!("{}", i + 1)
                    } else {
                        period_name(i as i64 + 1)
                    };
                    let style = if on { Style::new().fg(UP) } else { quiet };
                    lines[0].push(Span::styled(format!("{head:>5}"), style));
                    for side in 0..2 {
                        let v = p[side].get(i).filter(|_| i < begun);
                        let v = v.map_or("·".into(), |v| v.to_string());
                        let style = if on {
                            Style::new().fg(TEXT)
                        } else {
                            Style::new().fg(SOFT)
                        };
                        lines[side + 1].push(Span::styled(format!("{v:>5}"), style));
                    }
                }
            }
            lines[0].push(Span::styled(format!("{:>6}", "T"), quiet));
            for side in 0..2 {
                let score = format!("{:>6}", h.score(side));
                lines[side + 1].push(Span::styled(score, self.lit(side)));
            }
        }
        let mut right = [self.place_and_day(), String::new(), String::new()];
        if !h.to_tip() {
            right[1] = self.margin_text(h.score(0) - h.score(1));
            right[2] = self.chance(None).unwrap_or_default();
        }
        for (i, (line, right)) in lines.into_iter().zip(right).enumerate() {
            let style = if i == 0 { quiet } else { Style::new().fg(SOFT) };
            let right = vec![Span::styled(right, style), Span::raw(" ")];
            let (l, r) = fit_sides(area.width, &[(&line, &right), (&line, &[])]);
            f.render_widget(Row::from(l), rows[i]);
            f.render_widget(Row::from(r).alignment(Alignment::Right), rows[i]);
        }
    }

    /// The same in one line, for a short screen.
    fn draw_head(&self, f: &mut Frame, area: Rect) {
        let h = self.held();
        let mut left = vec![Span::raw(" ")];
        for side in 0..2 {
            let text = if h.to_tip() {
                format!("{}  ", h.team(side))
            } else {
                format!("{} {}  ", h.team(side), h.score(side))
            };
            left.push(Span::styled(text, self.lit(side)));
        }
        left.extend(self.clock());
        let mut says = vec![];
        if !h.to_tip() {
            says.push(self.margin_text(h.score(0) - h.score(1)));
            says.extend(self.chance(None));
        }
        let short = says.clone();
        says.push(self.place_and_day());
        let right = |says: Vec<String>| {
            vec![
                Span::styled(says.join(" · "), Style::new().fg(SOFT)),
                Span::raw(" "),
            ]
        };
        let (l, r) = fit_sides(
            area.width,
            &[(&left, &right(says)), (&left, &right(short)), (&left, &[])],
        );
        f.render_widget(Row::from(l), area);
        f.render_widget(Row::from(r).alignment(Alignment::Right), area);
    }

    /// The panels there are, where they aren't all on screen.
    fn draw_tabs(&self, f: &mut Frame, area: Rect) {
        if area.height == 0 {
            return;
        }
        let h = self.held();
        let mut line = vec![];
        for (i, p) in PANES.into_iter().enumerate() {
            if i > 0 {
                line.push(Span::styled("│", Style::new().fg(MUTED)));
            }
            let name = match p {
                Pane::Plays => "Plays",
                Pane::Margin => "Margin",
                _ => h.team(p.side().unwrap_or(0)),
            };
            let style = if p == self.focus {
                Style::new()
                    .fg(ACCENT)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::new().fg(SOFT)
            };
            line.push(Span::raw(" "));
            line.push(Span::styled(name.to_string(), style));
            line.push(Span::raw(" "));
        }
        f.render_widget(Row::from(line), area);
    }

    /// How a player's name looks: yours, theirs, or anyone's.
    fn named_style(&self, id: i64, plain: Color) -> Style {
        match self.people.get(&id).map(|m| m.side) {
            Some(Side::Asked | Side::Yours) => Style::new().fg(ACCENT),
            Some(Side::Theirs) => Style::new().fg(FORM),
            None => Style::new().fg(plain),
        }
    }

    fn draw_box(&self, f: &mut Frame, area: Rect, side: usize) {
        let h = self.held();
        if h.to_tip() {
            return self.draw_out(f, area, side);
        }
        let pane = [Pane::Away, Pane::Home][side];
        let nick = team_of(h.team(side)).map_or("", |t| t.nick);
        let title = vec![
            Span::styled(
                format!("{} {}", h.team(side), h.score(side)),
                self.lit(side),
            ),
            Span::styled(format!(" {nick}"), Style::new().fg(MUTED)),
        ];
        let lines = self.side(side);
        // Its border, its head: what is left shows some of them.
        let more = lines
            .len()
            .saturating_sub(area.height.saturating_sub(3).into());
        let right = if more > 0 {
            vec![Span::styled(
                format!("↕ {more} more"),
                Style::new().fg(MUTED),
            )]
        } else {
            vec![]
        };
        let block = self.frame(pane, title, right, area.width);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if lines.is_empty() || inner.height < 2 {
            let read = &h.detail_read;
            let why = match &read.failed {
                Some(why) if h.detail.is_none() => format!("couldn't read the lines: {why}"),
                _ if h.detail.is_none() => "reading the lines…".into(),
                _ => "no lines on record".into(),
            };
            return empty(f, inner, &why);
        }
        let (cols, name_w) = columns(inner.width, self.sort);
        let mark = |c: Col| match (c == self.sort, self.turned != (c == Col::Name)) {
            (false, _) => " ",
            (true, false) => "▾",
            (true, true) => "▴",
        };
        let head_style = |c: Col| {
            if c == self.sort {
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(MUTED)
            }
        };
        let mut head = vec![
            Span::styled(mark(Col::Name), head_style(Col::Name)),
            Span::styled(
                format!("{:<w$}", Col::Name.head(), w = name_w as usize),
                head_style(Col::Name),
            ),
        ];
        for c in &cols {
            let text = format!("{}{}", mark(*c), c.head());
            head.push(Span::styled(
                format!("{text:>w$}", w = c.width() as usize),
                head_style(*c),
            ));
        }
        let mut rows = vec![Row::from(head)];
        let room = inner.height as usize - 1;
        let men: Vec<(i64, String)> = lines.iter().map(|l| (l.player_id, String::new())).collect();
        let at = self.row(side, &men);
        let start = if at < room { 0 } else { at + 1 - room };
        let focused = self.focus == pane;
        let short = lines
            .iter()
            .any(|l| l.player_name.width() > name_w as usize);
        for (i, l) in lines.iter().enumerate().skip(start).take(room) {
            let here = focused && i == at;
            let mark = if here { "▸" } else { " " };
            let mut name = self.named_style(l.player_id, if here { TEXT } else { SOFT });
            if here {
                name = name.add_modifier(Modifier::BOLD);
            }
            let text = if short {
                initial(&l.player_name)
            } else {
                l.player_name.clone()
            };
            let mut row = vec![
                Span::styled(mark, Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
                Span::styled(cut(&text, name_w as usize), name),
            ];
            for c in &cols {
                let style = if h.changed.contains(&(l.player_id, *c)) {
                    Style::new().fg(UP).add_modifier(Modifier::BOLD)
                } else if *c == self.sort {
                    Style::new().fg(TEXT).add_modifier(Modifier::BOLD)
                } else if here {
                    Style::new().fg(TEXT)
                } else if c.value(l) == 0.0 {
                    Style::new().fg(MUTED)
                } else {
                    Style::new().fg(SOFT)
                };
                let w = c.width() as usize;
                row.push(Span::styled(format!("{:>w$}", c.text(l)), style));
            }
            rows.push(Row::from(row));
        }
        if room > lines.len() {
            let mut sum = BoxLine::default();
            for l in &lines {
                sum.min += l.min;
                sum.fpts += l.fpts;
                sum.pts += l.pts;
                sum.reb += l.reb;
                sum.ast += l.ast;
                sum.stl += l.stl;
                sum.blk += l.blk;
                sum.tov += l.tov;
                sum.fgm += l.fgm;
                sum.fga += l.fga;
                sum.fg3m += l.fg3m;
                sum.ftm += l.ftm;
                sum.fta += l.fta;
            }
            let quiet = Style::new().fg(MUTED);
            let mut row = vec![Span::styled(
                format!(" {:<w$}", "total", w = name_w as usize),
                quiet,
            )];
            for c in &cols {
                let w = c.width() as usize;
                // Five men's minutes at a time say nothing.
                let text = if *c == Col::Min {
                    String::new()
                } else {
                    c.text(&sum)
                };
                row.push(Span::styled(format!("{text:>w$}"), quiet));
            }
            rows.push(Row::from(row));
        }
        f.render_widget(Paragraph::new(rows), inner);
    }

    /// Before the tip, a box says who may miss the game.
    fn draw_out(&self, f: &mut Frame, area: Rect, side: usize) {
        let h = self.held();
        let pane = [Pane::Away, Pane::Home][side];
        let title = vec![
            Span::styled(
                h.team(side).to_string(),
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" out or doubtful", Style::new().fg(SOFT)),
        ];
        let block = self.frame(pane, title, vec![], area.width);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let out = match &h.out[side] {
            Out::Said(men) if men.is_empty() => return empty(f, inner, "nobody listed"),
            Out::Said(men) => men,
            Out::Reading => return empty(f, inner, "reading who is out…"),
            _ => return empty(f, inner, "who is out is said the day of the game"),
        };
        let men = self.men(side);
        let at = self.row(side, &men);
        let room = inner.height as usize;
        let start = if at < room { 0 } else { at + 1 - room };
        let name_w = out
            .iter()
            .map(|p| p.name.width())
            .max()
            .unwrap_or(0)
            .min(24);
        let rows: Vec<Row> = out
            .iter()
            .enumerate()
            .skip(start)
            .take(room)
            .map(|(i, p)| {
                let here = self.focus == pane && i == at;
                let mark = if here { "▸" } else { " " };
                let back = p.expected_return.as_deref().map(day_text);
                let more = [p.injury_type.clone(), back.map(|d| format!("back {d}"))];
                let more: Vec<String> = more.into_iter().flatten().collect();
                Row::from(vec![
                    Span::styled(mark, Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
                    Span::styled(
                        cut(&p.name, name_w),
                        self.named_style(p.player_id, if here { TEXT } else { SOFT }),
                    ),
                    Span::styled(format!("  {:<13}", p.status), Style::new().fg(FORM)),
                    Span::styled(more.join(" · "), Style::new().fg(MUTED)),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(rows), inner);
    }

    /// What the plays are narrowed to: "scoring · DAL".
    fn narrowed(&self) -> Option<String> {
        let h = self.held();
        let mut says: Vec<String> = vec![];
        if !self.kinds.is_empty() {
            says.push(said(&self.kinds, "and"));
        }
        match &self.who {
            Who::All => {}
            Who::Team(side) => says.push(h.team(*side).into()),
            Who::Whose(Side::Theirs) => says.push("their players".into()),
            Who::Whose(_) => says.push("your players".into()),
            Who::Player(_, name) => says.push(initial(name)),
        }
        (!says.is_empty()).then(|| says.join(" · "))
    }

    /// The kinds of play to pick from, by number, with how many there are of whoever is picked: with
    /// one player picked they read as his line.
    fn picker(&self, width: u16) -> Vec<Row<'static>> {
        let plays = &self.held().plays.plays;
        let cells = Kind::ALL.into_iter().enumerate().map(|(i, k)| {
            let keep = self.keep(vec![k]);
            let n = plays.iter().filter(|p| keep.takes(p)).count();
            let style = if self.kinds.contains(&k) {
                Style::new()
                    .fg(ACCENT)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else if n == 0 {
                Style::new().fg(MUTED)
            } else {
                Style::new().fg(SOFT)
            };
            vec![
                Span::styled(format!("{} ", i + 1), Style::new().fg(MUTED)),
                Span::styled(k.word(), style),
                Span::styled(format!(" {n}"), Style::new().fg(MUTED)),
            ]
        });
        let mut rows = wrap(cells.collect(), width.saturating_sub(2), 3);
        for r in &mut rows {
            r.spans.insert(0, Span::raw(" "));
        }
        rows
    }

    fn draw_plays(&self, f: &mut Frame, area: Rect) {
        let h = self.held();
        let items = self.items();
        // The rows each takes, and those on screen: they hold their place while plays come in over
        // them, and follow the cursor.
        let width = area.width.saturating_sub(2);
        let picker = if self.picking {
            self.picker(width)
        } else {
            vec![]
        };
        let room = (area.height.saturating_sub(2) as usize).saturating_sub(picker.len());
        let cursor = items
            .iter()
            .position(|i| matches!(i, Item::Line { id, .. } if self.play.is_none_or(|p| p == *id)));
        let place = |i: &Item| match i {
            Item::Line { position, .. } => Some(*position),
            Item::Period { .. } => None,
        };
        let mut start = match self.top.get() {
            Some(top) => {
                let below = |i: &Item| place(i).is_some_and(|p| p <= top);
                items.iter().position(below).unwrap_or(0)
            }
            None => 0,
        };
        let drawn: Vec<Vec<Row>> = items
            .iter()
            .enumerate()
            .map(|(i, item)| self.item(item, width, self.focus == Pane::Plays && cursor == Some(i)))
            .collect();
        if let Some(c) = cursor {
            start = start.min(c);
            while start < c && drawn[start..=c].iter().map(Vec::len).sum::<usize>() > room {
                start += 1;
            }
            if self.play.is_none() {
                start = 0;
            }
        }
        // The period's head shows with its first play.
        if start == 1 {
            start = 0;
        }
        let top = items[start.min(items.len())..].iter().find_map(place);
        self.top.set(top.filter(|_| start > 0));
        let newer = items[..start.min(items.len())]
            .iter()
            .filter(|i| place(i).is_some())
            .count();

        let mut title = vec![Span::styled(
            "Plays",
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        )];
        if let Some(what) = self.narrowed() {
            title.push(Span::styled(format!(" · {what}"), Style::new().fg(ACCENT)));
        }
        let right = if newer > 0 {
            vec![Span::styled(
                format!("↑ {newer} newer"),
                Style::new().fg(FORM),
            )]
        } else {
            vec![]
        };
        let block = self.frame(Pane::Plays, title, right, area.width);
        let [picks, inner] =
            Layout::vertical([Constraint::Length(picker.len() as u16), Constraint::Fill(1)])
                .areas(block.inner(area));
        f.render_widget(block, area);
        f.render_widget(Paragraph::new(picker), picks);
        if items.is_empty() {
            let read = &h.plays_read;
            let why = if h.to_tip() {
                "the plays come here as they happen".into()
            } else if let Some(why) = read.failed.as_ref().filter(|_| !read.done) {
                format!("couldn't read the plays: {why}")
            } else if !read.done {
                "reading the plays…".into()
            } else if self.narrowed().is_some() && !h.plays.plays.is_empty() {
                self.keep(self.kinds.clone()).none()
            } else if h.over() {
                "no plays are kept of this game".into()
            } else {
                "no plays yet".into()
            };
            return empty(f, inner, &why);
        }
        let rows: Vec<Row> = drawn.into_iter().skip(start).flatten().take(room).collect();
        f.render_widget(Paragraph::new(rows), inner);
    }

    /// One row of the plays' list, wrapped under itself: the clock, whose ball, what happened, and
    /// at the right the score where it moved.
    fn item(&self, item: &Item, width: u16, here: bool) -> Vec<Row<'static>> {
        let h = self.held();
        let (line, swing) = match item {
            Item::Period { n, away, home } => {
                let text = format!(" {} {away}  {} {home} ", h.team(0), h.team(1),);
                let head = format!(" {} ", period_name(*n));
                let rule = (width as usize).saturating_sub(head.width() + text.width() + 1);
                return vec![Row::from(vec![
                    Span::styled(head, Style::new().fg(TEXT).add_modifier(Modifier::BOLD)),
                    Span::styled("─".repeat(rule), Style::new().fg(MUTED)),
                    Span::styled(text, Style::new().fg(SOFT)),
                ])];
            }
            Item::Line { line, swing, .. } => (&**line, swing),
        };
        let mut score = None;
        let (first, mut body) = match line {
            Line::Play { play, .. } => {
                if play.points > 0 {
                    score = Some(format!(" {}–{}", play.away_score, play.home_score));
                }
                (play, self.look.words(play, &self.people))
            }
            Line::Subs { plays, .. } => (&plays[0], self.look.subs(plays, &self.people)),
            _ => return vec![],
        };
        // "14 pts" stays on one row.
        for i in 1..body.len() {
            if body[i].text == " " && body[i - 1].text.parse::<i64>().is_ok() {
                body[i].text = KEPT.into();
            }
        }
        match swing {
            Some(Swing::Tie) => body.extend([dim(" · "), print::warn("tied")]),
            Some(Swing::Lead) => {
                let team = first.team.as_deref().unwrap_or("");
                body.extend([dim(" · "), print::warn(format!("{team} leads"))]);
            }
            None => {}
        }
        let mark = if here { print::acc("▸") } else { plain(" ") };
        let lead = vec![
            mark,
            dim(format!("{:>5} ", clock_text(&first.clock))),
            print::mid(format!("{:<4} ", first.team.as_deref().unwrap_or(""))),
        ];
        let score_w = if score.is_some() { 9 } else { 0 };
        let rows = hang(lead, body, width.saturating_sub(score_w));
        let mut out: Vec<Row> = rows.iter().map(spans).collect();
        if let (Some(score), Some(first)) = (score, out.first_mut()) {
            let used: usize = first.spans.iter().map(Span::width).sum();
            let gap = (width as usize).saturating_sub(used + score.width() + 1);
            first.push_span(Span::raw(" ".repeat(gap)));
            first.push_span(Span::styled(
                score,
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
            ));
        }
        out
    }

    /// The margin through the game by the game's own clock, away above the line: every quarter is as
    /// wide as the next. Under it where it stood at the moment picked, or stands.
    fn draw_margin(&self, f: &mut Frame, area: Rect) {
        let h = self.held();
        let title = vec![Span::styled(
            "Margin",
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        )];
        let history = h.history();
        let v: Vec<f64> = history.iter().map(|m| m.margin() as f64).collect();
        let most = v.iter().copied().fold(0.0, |a: f64, b| a.max(b.abs()));
        let right = if history.len() > 1 {
            vec![Span::styled(
                format!("largest lead {most:.0}"),
                Style::new().fg(MUTED),
            )]
        } else {
            vec![]
        };
        let block = self.frame(Pane::Margin, title, right, area.width);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if history.len() < 2 || inner.height < 3 {
            let why = if h.to_tip() {
                "the margin draws once the game has run a while"
            } else if h.detail.is_none() && h.detail_read.failed.is_none() {
                "reading the score's history…"
            } else if h.over() {
                "no score history was kept of this game"
            } else {
                "the margin draws once the game has run a while"
            };
            return empty(f, inner, why);
        }
        let [plot, periods, says] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(inner);
        let [gutter, plot] =
            Layout::horizontal([Constraint::Length(4), Constraint::Fill(1)]).areas(plot);
        let quiet = Style::new().fg(MUTED);
        // Whose side is whose, and how far each has led.
        let far = |sign: f64| v.iter().map(|v| v * sign).fold(0.0, f64::max);
        let (above, below) = (far(1.0), far(-1.0));
        if gutter.height >= 2 {
            let at = |y: u16| Rect {
                y,
                height: 1,
                ..gutter
            };
            let label = |side: usize| Span::styled(h.team(side).to_string(), quiet);
            f.render_widget(label(0), at(gutter.y));
            f.render_widget(label(1), at(gutter.bottom() - 1));
            if gutter.height >= 6 {
                let most = |v: f64| Span::styled(format!("+{v:.0}"), quiet);
                f.render_widget(most(above), at(gutter.y + 1));
                f.render_widget(most(below), at(gutter.bottom() - 2));
            }
        }
        // By the game's own clock, which a correction can turn back: the line never goes back.
        let mut t: Vec<f64> = history.iter().map(|m| f64::from(m.played())).collect();
        for i in 1..t.len() {
            t[i] = t[i].max(t[i - 1]);
        }
        let last = history.len() - 1;
        let (from, to) = (t[0], t[last].max(t[0] + 1.0));
        // Each side has the room its lead needs, and some when it never led.
        let (top, bottom) = (
            above.max(most / 4.0).max(2.0),
            below.max(most / 4.0).max(2.0),
        );
        let at = self.moment.unwrap_or(last).min(last);
        let line: Vec<(f64, f64)> = t.iter().copied().zip(v.iter().copied()).collect();
        let zero = [(from, 0.0), (to, 0.0)];
        let rule = [(t[at], -bottom), (t[at], top)];
        let here = [(t[at], v[at])];
        let drawn = |data, color: Color| {
            Dataset::default()
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::new().fg(color))
                .data(data)
        };
        let mut sets = vec![drawn(&zero, MUTED)];
        if self.moment.is_some() {
            sets.push(drawn(&rule, SOFT));
        }
        sets.push(drawn(&line, ACCENT));
        sets.push(
            Dataset::default()
                .marker(Marker::Dot)
                .graph_type(GraphType::Scatter)
                .style(Style::new().fg(TEXT).add_modifier(Modifier::BOLD))
                .data(&here),
        );
        let chart = Chart::new(sets)
            .legend_position(None)
            .x_axis(Axis::default().bounds([from, to]))
            .y_axis(Axis::default().bounds([-bottom, top]));
        f.render_widget(chart, plot);
        let mut free = plot.x;
        // Where each period began.
        for n in history[0].period.max(1)..=history[last].period {
            let start = Moment {
                period: n,
                ..Default::default()
            };
            let t = f64::from(start.played()).clamp(from, to);
            let x = plot.x + ((t - from) / (to - from) * f64::from(plot.width - 1)) as u16;
            let name = period_name(n);
            let w = name.width() as u16;
            if x >= free && x + w <= plot.right() {
                let at = Rect {
                    x,
                    width: w,
                    ..periods
                };
                f.render_widget(Span::styled(name, quiet), at);
                free = x + w + 1;
            }
        }
        let m = history[at];
        let bold = Style::new().fg(TEXT).add_modifier(Modifier::BOLD);
        let mut line = vec![Span::raw(" ")];
        if self.moment.is_some() {
            let when = moment_text(m.period, m.game_clock.as_deref());
            let score = format!("{when} · {}–{} · ", m.away_score, m.home_score);
            line.push(Span::styled(score, Style::new().fg(SOFT)));
        }
        line.push(Span::styled(self.margin_text(m.margin()), bold));
        let mut more: Vec<String> = self.chance(Some(at)).into_iter().collect();
        if h.over() && self.moment.is_none() {
            more.extend(self.chance_at_tip());
        }
        for c in more {
            line.push(Span::styled(format!(" · {c}"), Style::new().fg(SOFT)));
        }
        f.render_widget(Row::from(line), says);
    }

    /// What stands at the end of the last line: what is being read, what couldn't be, and whether the
    /// pushes come.
    fn says(&self) -> Option<(String, Color)> {
        if let Some((_, name)) = &self.opening {
            return Some((format!("◌ reading {}…", initial(name)), FORM));
        }
        if let Some(said) = &self.said {
            return Some((said.clone(), FORM));
        }
        let h = self.held();
        let failed = [&h.detail_read, &h.plays_read]
            .into_iter()
            .find_map(|r| r.failed.clone());
        if let Some(why) = failed {
            return Some((format!("couldn't read it all: {why}"), FORM));
        }
        let waits = self.night.iter().any(|h| !h.over());
        match &self.wire {
            Wire::Up if h.live() => Some(("● live".into(), UP)),
            Wire::Away if waits => Some(("◌ connecting…".into(), FORM)),
            Wire::Ended if waits => Some(("◌ no stream: read every 30 s".into(), FORM)),
            _ => None,
        }
    }

    fn draw_keys(&self, f: &mut Frame, area: Rect) {
        let games = self.night.len() > 1;
        let mut keys: Vec<(&'static str, &'static str)> = match self.focus {
            Pane::Away | Pane::Home if self.held().to_tip() => {
                vec![("↑↓", "player"), ("⏎", "his season")]
            }
            Pane::Away | Pane::Home => vec![
                ("↑↓", "player"),
                ("←→", "sort"),
                ("r", "reverse"),
                ("⏎", "his season"),
                ("p", "his plays"),
                ("f", "filter plays"),
            ],
            Pane::Plays if self.picking => {
                vec![("1-9", "kinds"), ("0", "every play"), ("f", "done")]
            }
            Pane::Plays => vec![
                ("↑↓", "play"),
                ("f", "filter"),
                ("t", "whose"),
                ("p", "his plays"),
                ("⏎", "his season"),
            ],
            Pane::Margin => vec![("←→", "moment"), ("home end", "tip, now")],
        };
        keys.insert(keys.len().min(2), ("⇥", "panel"));
        if games {
            keys.insert(3.min(keys.len()), ("[ ]", "game"));
        }
        let right = match self.says() {
            Some((text, color)) => vec![Span::styled(format!("{text} "), Style::new().fg(color))],
            None => vec![],
        };
        // Closing it is always said; the rest as it fits.
        let w = |s: &[Span]| s.iter().map(Span::width).sum::<usize>();
        let one = |(k, what): (&'static str, &'static str)| {
            vec![
                Span::raw(" "),
                Span::styled(k, Style::new().fg(TEXT).add_modifier(Modifier::BOLD)),
                Span::styled(format!(" {what} "), Style::new().fg(MUTED)),
            ]
        };
        let close = one(("q", "close"));
        let room = (area.width as usize).saturating_sub(w(&close) + w(&right));
        let mut line = vec![];
        for k in keys {
            let k = one(k);
            if w(&line) + w(&k) > room {
                break;
            }
            line.extend(k);
        }
        line.extend(close);
        f.render_widget(Row::from(line), area);
        f.render_widget(Row::from(right).alignment(Alignment::Right), area);
    }
}

/// A line in the middle of a panel with nothing to show.
fn empty(f: &mut Frame, area: Rect, why: &str) {
    if area.height == 0 {
        return;
    }
    let rows = (why.width() as u16).div_ceil(area.width.max(1)).max(1);
    f.render_widget(
        Paragraph::new(why.to_string())
            .style(Style::new().fg(MUTED))
            .alignment(Alignment::Center)
            .wrap(ratatui::widgets::Wrap { trim: true }),
        middle(area, rows.min(area.height)),
    );
}

/// "Victor Wembanyama" as "V. Wembanyama", as the plays name him.
fn initial(name: &str) -> String {
    match (name.chars().next(), name.split_once(' ')) {
        (Some(c), Some((_, rest))) if !name.contains(". ") => format!("{c}. {rest}"),
        _ => name.to_string(),
    }
}

/// A text in exactly `w` columns.
fn cut(text: &str, w: usize) -> String {
    let have = text.width();
    if have <= w {
        return format!("{text}{}", " ".repeat(w - have));
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw + 1 > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out.push('…');
    out + &" ".repeat(w.saturating_sub(used + 1))
}

fn spans(b: &print::Block) -> Row<'static> {
    let segs: &[Seg] = match b {
        print::Block::Line(s) => s,
        _ => &[],
    };
    Row::from_iter(segs.iter().map(|s| Span::styled(s.text.clone(), s.style)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{MIN_COLS, MIN_ROWS};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use serde_json::json;

    const WEMBY: i64 = 1641705;
    const CASTLE: i64 = 1642264;
    const FLAGG: i64 = 1642843;
    const GAME: &str = "0022600400";
    const NEXT: &str = "0022600401";

    fn game(id: &str, away: &str, home: &str, status: &str) -> Value {
        json!({
            "game_id": id, "game_date": "2026-12-22", "away_team": away, "home_team": home,
            "away_score": if status == "scheduled" { None } else { Some(78) },
            "home_score": if status == "scheduled" { None } else { Some(71) },
            "status": status, "start_time_et": "19:30",
        })
    }

    /// A line: minutes, points, rebounds, field goals made and tried, fantasy points.
    fn line(who: (i64, &str), team: Option<&str>, n: [i64; 6]) -> Value {
        json!({
            "player_id": who.0, "player_name": who.1, "team": team, "game_id": GAME,
            "min": n[0], "pts": n[1], "reb": n[2], "ast": 1, "stl": 1, "blk": 1, "tov": 1,
            "fgm": n[3], "fga": n[4], "fg3m": 1, "ftm": 2, "fta": 3, "fpts": n[5],
        })
    }

    fn moment(period: i64, clock: &str, away: i64, home: i64, status: i64) -> Value {
        json!({
            "period": period, "game_clock": clock, "away_score": away, "home_score": home,
            "game_status": status, "home_win_chance": 0.28, "captured_at": "2026-12-23T01:00:00",
        })
    }

    fn detail(status: &str, source: &str) -> Value {
        let mut on = game(GAME, "SAS", "DAL", status);
        on["period"] = json!(3);
        on["game_clock"] = json!("PT07M23.00S");
        json!({
            "game": on,
            "away_periods": [30, 28, 20, 0], "home_periods": [25, 30, 16, 0],
            "score_history": [
                { "period": null, "game_clock": "", "away_score": 0, "home_score": 0, "game_status": 2 },
                moment(1, "PT12M00.00S", 0, 0, 2),
                moment(1, "PT06M00.00S", 10, 14, 2),
                moment(2, "PT06M00.00S", 40, 39, 2),
                moment(3, "PT07M23.00S", 78, 71, if status == "final" { 3 } else { 2 }),
            ],
            "lines": [
                line((WEMBY, "Victor Wembanyama"), Some("SAS"), [28, 24, 11, 9, 14, 52]),
                line((CASTLE, "Stephon Castle"), Some("SAS"), [30, 15, 4, 9, 11, 33]),
                line((2, "Devin Vassell"), Some("SAS"), [26, 15, 3, 4, 9, 21]),
                line((FLAGG, "Cooper Flagg"), Some("DAL"), [31, 22, 8, 8, 17, 41]),
            ],
            "lines_source": source,
        })
    }

    fn play(id: i64, period: i64, team: &str, who: (i64, &str), kind: &str, at: [i64; 3]) -> Value {
        json!({
            "play_id": id, "position": id * 10, "period": period, "clock": "PT07M23.00S",
            "kind": kind, "team": team, "player_id": who.0, "player": who.1,
            "words": format!("play {id}"), "points": at[0], "away_score": at[1],
            "home_score": at[2], "players": [who.0],
        })
    }

    /// Dallas in front, San Antonio past them, a rebound, a tie, and San Antonio in front again.
    fn plays(rev: i64) -> Value {
        let wemby = (WEMBY, "V. Wembanyama");
        let flagg = (FLAGG, "C. Flagg");
        json!({ "game_id": GAME, "rev": rev, "final": false, "plays": [
            play(1, 1, "DAL", flagg, "2pt", [2, 0, 2]),
            play(2, 1, "SAS", wemby, "3pt", [3, 3, 2]),
            play(3, 1, "SAS", wemby, "rebound", [0, 3, 2]),
            play(4, 2, "DAL", flagg, "freethrow", [1, 3, 3]),
            play(5, 2, "SAS", wemby, "block", [0, 3, 3]),
            play(6, 2, "SAS", (CASTLE, "S. Castle"), "2pt", [2, 5, 3]),
        ]})
    }

    fn look() -> Look {
        Look {
            cols: 80,
            origin: "https://cv.test".into(),
            clock: super::super::dime::Clock {
                offset_min: -360,
                name: "CT".into(),
            },
        }
    }

    fn night(games: Vec<Value>, follow: bool) -> GameView {
        let night = json!({ "date": "2026-12-22", "games": games });
        let people = [(
            WEMBY,
            Person {
                name: "Victor Wembanyama".into(),
                side: Side::Yours,
            },
        )];
        GameView::new(
            serde_json::from_value(night).unwrap(),
            0,
            follow,
            people.into(),
            look(),
        )
    }

    fn say(v: &mut GameView, event: &str, data: Value) {
        v.event(&json!({ "event": event, "game": GAME, "data": data }));
    }

    fn sheet(status: i64, clock: &str, away: i64, home: i64, lines: Vec<Value>) -> Value {
        json!({ "game_date": "2026-12-22", "lines": lines, "games": [{
            "game_id": GAME, "period": 3, "game_clock": clock, "away_score": away,
            "home_score": home, "game_status": status, "captured_at": "2026-12-23T01:05:00",
        }]})
    }

    /// The game on, read, with its stream up.
    fn live() -> GameView {
        let mut v = night(
            vec![
                game(GAME, "SAS", "DAL", "in_progress"),
                game(NEXT, "CHI", "BOS", "scheduled"),
            ],
            true,
        );
        assert_eq!(v.wants(), [Want::Detail(0), Want::Plays(0)]);
        say(&mut v, "_detail", detail("in_progress", "live"));
        say(&mut v, "_plays", plays(40));
        say(&mut v, "_up", Value::Null);
        // The plays may have moved while the stream was coming up; the lines were just asked for.
        assert_eq!(v.wants(), [Want::Plays(0)]);
        say(&mut v, "_plays", plays(40));
        v
    }

    fn screen(v: &GameView, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| v.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        let row = |y: u16| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>();
        (0..h).map(row).collect::<Vec<_>>().join("\n")
    }

    fn keys(v: &mut GameView, keys: &str) {
        for c in keys.chars() {
            let key = match c {
                '←' => Key::Left,
                '→' => Key::Right,
                '↑' => Key::Up,
                '↓' => Key::Down,
                '\t' => Key::Tab,
                '\r' => Key::Enter,
                '\x1b' => Key::Esc,
                c => Key::Char(c),
            };
            assert_eq!(v.key(key), Flow::Go, "{c:?}");
        }
    }

    fn names(v: &GameView, side: usize) -> Vec<&str> {
        v.side(side)
            .iter()
            .map(|l| l.player_name.as_str())
            .collect()
    }

    fn listed(v: &GameView) -> Vec<i64> {
        let id = |i: &Item| match i {
            Item::Line { id, .. } => Some(*id),
            Item::Period { .. } => None,
        };
        v.items().iter().filter_map(id).collect()
    }

    #[test]
    fn shows_all_of_a_live_game() {
        let v = live();
        let s = screen(&v, 180, 46);
        for text in [
            "▸SAS 78 DAL 71 Q3 7:23",
            "CHI BOS 6:30 PM",
            "San Antonio Spurs",
            "SAS +7",
            "SAS 72% to win",
            "V. Wembanyama   28  24  11",
            "9/14   2/3   52",
            "Cooper Flagg",
            "Plays",
            "Margin",
            "largest lead 7",
            "● live",
            "q close",
        ] {
            assert!(s.contains(text), "{text:?} in\n{s}");
        }
        // The total under each box, and the period that is on made up from the score.
        assert!(s.contains("total               54"), "{s}");
        assert_eq!(
            v.held().periods().unwrap(),
            [[30, 28, 20, 0], [25, 30, 16, 0]]
        );
    }

    #[test]
    fn a_box_sorts_by_any_column() {
        let mut v = live();
        let by = |v: &mut GameView, c: Col| {
            v.sort = c;
            names(v, 0)
                .iter()
                .map(|n| n.split(' ').next_back().unwrap())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(by(&mut v, Col::Fpts), "Wembanyama Castle Vassell");
        assert_eq!(by(&mut v, Col::Min), "Castle Wembanyama Vassell");
        // The same points: more fantasy points first. The same makes: fewer tries first.
        assert_eq!(by(&mut v, Col::Pts), "Wembanyama Castle Vassell");
        assert_eq!(by(&mut v, Col::Fg), "Castle Wembanyama Vassell");
        assert_eq!(by(&mut v, Col::Name), "Vassell Castle Wembanyama");

        // The keys reach every column and come round again, the most first in each.
        v.sort = Col::Fpts;
        keys(&mut v, "r");
        assert_eq!(names(&v, 0)[0], "Devin Vassell");
        assert!(screen(&v, 180, 46).contains("▴FPTS"));
        let mut seen = vec![];
        for _ in 0..COLS.len() {
            keys(&mut v, "→");
            seen.push(v.sort);
            assert!(!v.turned);
        }
        assert_eq!(seen, [&COLS[..]].concat());
        keys(&mut v, "←");
        assert_eq!(v.sort, Col::Ft);
    }

    #[test]
    fn a_short_box_says_how_many_more_there_are() {
        let mut v = live();
        assert!(!screen(&v, 180, 46).contains("more"));
        let bench: Vec<Value> = (100..110)
            .map(|id| line((id, "Bench Player"), Some("SAS"), [1, 0, 0, 0, 0, id - 100]))
            .collect();
        say(&mut v, "lines", sheet(2, "PT07M00.00S", 78, 71, bench));
        // Nine rows between its borders and under its head, for thirteen players.
        v.focus = Pane::Away;
        let s = screen(&v, 80, 15);
        assert!(s.contains("↕ 4 more"), "{s}");
        // The last of them is a key away.
        keys(&mut v, "G");
        assert!(screen(&v, 80, 15)
            .lines()
            .any(|l| l.contains("▸Bench Player")));
    }

    #[test]
    fn a_narrow_box_keeps_the_column_it_is_sorted_by() {
        for sort in COLS {
            for w in 30..90 {
                let (cols, left) = columns(w, sort);
                assert!(sort == Col::Name || cols.contains(&sort), "{sort:?} in {w}");
                assert!(left >= NAME_W || cols.len() <= 5, "{sort:?} in {w}");
                let used: u16 = cols.iter().map(|c| c.width()).sum();
                assert!(used < w, "{sort:?} in {w}");
            }
        }
        assert_eq!(columns(70, Col::Fpts).0, COLS[1..]);
    }

    #[test]
    fn the_first_lines_of_a_game_are_no_change() {
        let mut v = live();
        v.night[0].lines.clear();
        let two = || {
            vec![
                line(
                    (WEMBY, "Victor Wembanyama"),
                    Some("SAS"),
                    [28, 24, 11, 9, 14, 50],
                ),
                line((7, "Devin Vassell"), Some("SAS"), [25, 12, 2, 5, 10, 20]),
            ]
        };
        say(&mut v, "snapshot", sheet(2, "PT07M12.00S", 78, 71, two()));
        assert_eq!(v.held().lines.len(), 2);
        assert!(v.held().changed.is_empty(), "{:?}", v.held().changed);
        let mut next = two();
        next[1] = line((7, "Devin Vassell"), Some("SAS"), [25, 14, 2, 6, 11, 22]);
        say(&mut v, "lines", sheet(2, "PT06M50.00S", 80, 71, next));
        assert!(v.held().changed.contains(&(7, Col::Pts)));
        assert!(!v.held().changed.iter().any(|(id, _)| *id == WEMBY));
    }

    #[test]
    fn a_push_changes_the_box_the_score_and_the_margin() {
        let mut v = live();
        let hot = line((WEMBY, "Victor Wembanyama"), None, [29, 27, 11, 10, 15, 56]);
        say(&mut v, "lines", sheet(2, "PT06M50.00S", 81, 71, vec![hot]));
        let s = screen(&v, 180, 46);
        assert!(s.contains("V. Wembanyama   29  27  11"), "{s}");
        assert!(s.contains("▸SAS 81 DAL 71 Q3 6:50"), "{s}");
        assert!(s.contains("SAS +10"), "{s}");
        assert_eq!(v.held().periods().unwrap()[0], [30, 28, 23, 0]);
        // What it changed is lit; what it didn't isn't.
        let lit = |c| v.held().changed.contains(&(WEMBY, c));
        assert!(lit(Col::Pts) && lit(Col::Fpts) && lit(Col::Fg) && !lit(Col::Reb));
        // A read that left before the push doesn't take it back.
        say(&mut v, "_detail", detail("in_progress", "live"));
        assert!(screen(&v, 180, 46).contains("V. Wembanyama   29  27  11"));
        assert_eq!(v.held().score(0), 81);
        // Nor does a late push once it is over.
        say(&mut v, "final", sheet(3, "", 101, 99, vec![]));
        say(&mut v, "lines", sheet(2, "PT00M02.00S", 99, 99, vec![]));
        assert_eq!((v.held().over(), v.held().score(0)), (true, 101));
        assert_eq!(v.wants(), [Want::Detail(0)], "its settled lines");
    }

    #[test]
    fn plays_come_in_order_and_a_gap_reads_them_again() {
        let mut v = live();
        let change = |rev: i64, p: Value| {
            json!({ "game_id": GAME, "game_date": "2026-12-22", "rev": rev, "final": false,
                    "plays": [p], "gone": [] })
        };
        let wemby = (WEMBY, "V. Wembanyama");
        say(
            &mut v,
            "plays",
            change(41, play(7, 3, "SAS", wemby, "3pt", [3, 8, 3])),
        );
        assert_eq!(listed(&v), [7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(v.wants(), []);
        // 42 never came: 43 waits for the plays to be read again, and is laid over them.
        say(
            &mut v,
            "plays",
            change(43, play(9, 3, "SAS", wemby, "3pt", [3, 11, 3])),
        );
        assert_eq!(v.wants(), [Want::Plays(0)]);
        say(&mut v, "_plays", plays(42));
        assert_eq!(listed(&v)[..2], [9, 6]);
        // Another game's are kept for when it is looked at.
        let mut other = change(3, play(1, 1, "CHI", (5, "C. White"), "2pt", [2, 2, 0]));
        other["game_id"] = json!(NEXT);
        say(&mut v, "plays", other);
        assert_eq!(v.wants(), []);
    }

    #[test]
    fn lead_changes_and_periods_come_from_every_play() {
        let mut v = live();
        let swings = |v: &GameView| -> Vec<(i64, Swing)> {
            let of = |i: &Item| match i {
                Item::Line { id, swing, .. } => swing.map(|s| (*id, s)),
                Item::Period { .. } => None,
            };
            v.items().iter().filter_map(of).collect()
        };
        assert_eq!(swings(&v), [(4, Swing::Tie), (2, Swing::Lead)]);
        let periods = |v: &GameView| -> Vec<(i64, i64, i64)> {
            let of = |i: &Item| match i {
                Item::Period { n, away, home } => Some((*n, *away, *home)),
                Item::Line { .. } => None,
            };
            v.items().iter().filter_map(of).collect()
        };
        assert_eq!(periods(&v), [(2, 2, 1), (1, 3, 2)]);
        // San Antonio's alone: the same scores and the same lead.
        v.who = Who::Team(0);
        assert_eq!(listed(&v), [6, 5, 3, 2]);
        assert_eq!(swings(&v), [(2, Swing::Lead)]);
        assert_eq!(periods(&v), [(2, 2, 1), (1, 3, 2)]);
    }

    #[test]
    fn the_plays_filter_by_kind_side_and_player() {
        let mut v = live();
        keys(&mut v, "f");
        let s = screen(&v, 180, 46);
        assert_eq!(v.focus, Pane::Plays);
        assert!(s.contains("1 scoring 4   2 threes 1   3 rebounds 1"), "{s}");
        assert!(s.contains("1-9 kinds"), "{s}");
        keys(&mut v, "36");
        assert_eq!(listed(&v), [5, 3]);
        assert!(screen(&v, 180, 46).contains("Plays · rebounds and blocks"));
        // The same number takes a kind back off; 0 brings every play back.
        keys(&mut v, "6");
        assert_eq!(listed(&v), [3]);
        keys(&mut v, "0");
        assert_eq!(listed(&v).len(), 6);

        // Whose: each side's, then your players'; they and the kinds go together.
        keys(&mut v, "t1");
        assert_eq!(listed(&v), [6, 2]);
        keys(&mut v, "t");
        assert_eq!(listed(&v), [4, 1]);
        keys(&mut v, "t");
        assert_eq!(v.who, Who::Whose(Side::Yours));
        assert_eq!(listed(&v), [2]);
        assert!(screen(&v, 180, 46).contains("Plays · scoring · your players"));
        keys(&mut v, "t0");
        assert_eq!(listed(&v).len(), 6);

        // Esc closes the line of kinds, and only then the view.
        assert!(v.picking);
        keys(&mut v, "\x1b");
        assert!(!v.picking);
        assert_eq!(v.key(Key::Esc), Flow::Quit);
    }

    #[test]
    fn a_players_plays_from_his_line() {
        let mut v = live();
        keys(&mut v, "↓p");
        assert_eq!(v.who, Who::Player(CASTLE, "Stephon Castle".into()));
        assert_eq!((listed(&v), v.focus), (vec![6], Pane::Away));
        // None of a kind says so.
        keys(&mut v, "5");
        let s = screen(&v, 180, 46);
        assert!(s.contains("no steals by Stephon Castle"), "{s}");
        // Again on him: everyone's.
        v.focus = Pane::Away;
        keys(&mut v, "0p");
        assert_eq!(v.who, Who::All);
        // Where the plays aren't on screen, they come on.
        v.focus = Pane::Away;
        assert!(!screen(&v, 80, 16).contains("Plays · "));
        keys(&mut v, "p");
        assert_eq!(v.focus, Pane::Plays);
        let s = screen(&v, 80, 16);
        assert!(s.contains("Plays · S. Castle"), "{s}");
    }

    #[test]
    fn the_plays_hold_their_place_while_more_come() {
        let mut v = live();
        v.focus = Pane::Plays;
        let many: Vec<Value> = (1..=60)
            .map(|i| play(i, 1, "SAS", (WEMBY, "V. Wembanyama"), "rebound", [0, 0, 0]))
            .collect();
        v.night[0].plays =
            serde_json::from_value(json!({ "rev": 50, "final": false, "plays": many })).unwrap();
        keys(&mut v, "dddd");
        assert_eq!(v.play, Some(20));
        let before = screen(&v, 80, 24);
        let first = |s: &str| s.lines().find(|l| l.contains("play ")).unwrap().to_string();
        assert!(before.contains("newer"), "{before}");
        say(
            &mut v,
            "plays",
            json!({ "game_id": GAME, "game_date": "2026-12-22", "rev": 51, "final": false,
            "plays": [play(61, 1, "SAS", (WEMBY, "V. Wembanyama"), "rebound", [0, 0, 0])], "gone": [] }),
        );
        assert_eq!(first(&screen(&v, 80, 24)), first(&before));
        // Back at the newest, it stays with whichever is newest.
        keys(&mut v, "g");
        assert_eq!(v.play, None);
        assert!(first(&screen(&v, 80, 24)).contains("play 61"));
    }

    #[test]
    fn the_margin_runs_on_the_games_clock() {
        let at = |period: i64, clock: &str| {
            let m: Moment = serde_json::from_value(moment(period, clock, 0, 0, 2)).unwrap();
            m.played()
        };
        assert_eq!(at(0, ""), 0);
        assert_eq!(at(1, "PT12M00.00S"), 0);
        assert_eq!(at(3, "PT07M23.00S"), 2 * 720 + 277);
        assert_eq!(at(4, "PT00M00.00S"), 48 * 60);
        assert_eq!(at(6, "PT05M00.00S"), 53 * 60);
        assert_eq!(at(6, "PT01M00.40S"), 57 * 60);
        assert_eq!(at(2, ""), 720);
        // Each quarter is as wide as the last, however long the half was.
        let s = screen(&live(), 180, 46);
        let marks = s
            .lines()
            .find(|l| l.contains("Q1  ") && l.contains("Q3"))
            .expect("the quarters");
        let x = |q: &str| {
            marks
                .chars()
                .collect::<String>()
                .split(q)
                .next()
                .unwrap()
                .chars()
                .count() as i64
        };
        assert!((x("Q3") - 2 * x("Q2") + x("Q1")).abs() <= 1, "{marks}");
    }

    #[test]
    fn the_margin_reads_out_a_moment() {
        let mut v = live();
        v.focus = Pane::Margin;
        keys(&mut v, "←←");
        let s = screen(&v, 180, 46);
        assert!(
            s.contains("Q1 6:00 · 10–14 · DAL +4 · SAS 72% to win"),
            "{s}"
        );
        keys(&mut v, "→→→");
        assert_eq!(v.moment, None);
        // A finished game's chance is the one at the tip.
        let mut v = night(vec![game(GAME, "SAS", "DAL", "final")], false);
        say(&mut v, "_detail", detail("final", "settled"));
        let s = screen(&v, 180, 46);
        assert!(s.contains("SAS won · SAS 72% at the tip"), "{s}");
        assert!(!s.contains("live"), "{s}");
    }

    #[test]
    fn a_game_to_come_says_who_is_out_and_then_tips() {
        let mut v = night(vec![game(GAME, "SAS", "DAL", "scheduled")], true);
        assert_eq!(
            v.wants(),
            [Want::Detail(0), Want::Out(0, 0), Want::Out(0, 1)]
        );
        let out = |side: i64, game: &str, men: Value| {
            json!({ "event": "_out", "game": GAME, "side": side,
                    "data": { "game_id": game, "injured_players": men } })
        };
        v.event(&out(
            0,
            GAME,
            json!([{ "player_id": 2, "name": "Devin Vassell", "status": "Doubtful",
                                       "injury_type": "Knee", "expected_return": "2026-12-26" }]),
        ));
        // Dallas's next game is another one.
        v.event(&out(1, "0022600399", json!([])));
        let s = screen(&v, 130, 30);
        assert!(s.contains("Devin Vassell  Doubtful"), "{s}");
        assert!(s.contains("Knee · back Dec 26"), "{s}");
        assert!(s.contains("who is out is said the day of the game"), "{s}");
        assert!(s.contains("6:30 PM"), "{s}");
        // He opens like any other player.
        keys(&mut v, "\r");
        assert_eq!(v.wants(), [Want::Player(2)]);
        // The tip: the lines are the boxes, and the plays are asked for.
        say(&mut v, "_up", Value::Null);
        let first = line(
            (WEMBY, "Victor Wembanyama"),
            Some("SAS"),
            [1, 2, 0, 1, 1, 3],
        );
        say(&mut v, "lines", sheet(2, "PT11M00.00S", 2, 0, vec![first]));
        assert!(v.wants().contains(&Want::Plays(0)));
        assert!(names(&v, 0) == ["Victor Wembanyama"]);
    }

    #[test]
    fn other_games_are_a_key_away() {
        let mut v = live();
        keys(&mut v, "↓p]");
        assert_eq!(v.title(), "CHI at BOS");
        assert_eq!(v.who, Who::All, "his plays are the other game's");
        assert_eq!(
            v.wants(),
            [
                Want::Title("CHI at BOS".into()),
                Want::Detail(1),
                Want::Out(1, 0),
                Want::Out(1, 1)
            ]
        );
        // Back: it is held, so nothing is read again.
        keys(&mut v, "]");
        assert_eq!(v.wants(), [Want::Title("SAS at DAL".into())]);
        assert_eq!(names(&v, 0)[0], "Victor Wembanyama");
    }

    #[test]
    fn a_game_that_ended_off_screen_is_read_again_once_you_are_back() {
        let mut v = live();
        keys(&mut v, "]");
        v.wants();
        let end = sheet(3, "PT00M00.00S", 110, 104, vec![]);
        v.event(&json!({ "event": "final", "data": end }));
        assert_eq!(v.wants(), [], "it isn't the one on screen");
        keys(&mut v, "[");
        assert!(v.wants().contains(&Want::Detail(0)));
        say(&mut v, "_detail", detail("final", "settled"));
        // Its last read is held now: coming back asks nothing.
        keys(&mut v, "][");
        assert!(!v.wants().contains(&Want::Detail(0)));
    }

    #[test]
    fn a_player_named_who_sat_out_is_said() {
        let over = || night(vec![game(GAME, "SAS", "DAL", "final")], false);
        let mut v = over();
        v.point("SAS", 7, "Luke Kornet");
        say(&mut v, "_detail", detail("final", "settled"));
        let s = screen(&v, 180, 46);
        assert!(s.contains("Luke Kornet didn't play"), "{s}");
        let mut v = over();
        v.point("SAS", CASTLE, "Stephon Castle");
        say(&mut v, "_detail", detail("final", "settled"));
        assert!(!screen(&v, 180, 46).contains("didn't play"));
        assert_eq!(v.man().map(|m| m.0), Some(CASTLE));
    }

    #[test]
    fn without_the_stream_it_reads_on_a_timer() {
        let mut v = live();
        say(&mut v, "_lost", Value::Null);
        assert_eq!(v.wants(), [Want::Tick(TICK_MS)]);
        assert!(screen(&v, 180, 46).contains("connecting"));
        say(&mut v, "_tick", Value::Null);
        let wants = v.wants();
        assert!(wants.contains(&Want::Night) && wants.contains(&Want::Plays(0)));
        assert!(wants.contains(&Want::Tick(TICK_MS)), "{wants:?}");
        let mut later = game(GAME, "SAS", "DAL", "in_progress");
        later["away_score"] = json!(88);
        say(
            &mut v,
            "_night",
            json!({ "date": "2026-12-22", "games": [later] }),
        );
        assert_eq!(v.held().score(0), 88);
        // Back up, the timer's next answer asks for nothing.
        say(&mut v, "_plays", plays(44));
        say(&mut v, "_up", Value::Null);
        v.wants();
        say(&mut v, "_tick", Value::Null);
        assert_eq!(v.wants(), []);
    }

    #[test]
    fn a_read_that_fails_is_tried_again_and_said() {
        let mut v = night(vec![game(GAME, "SAS", "DAL", "final")], false);
        v.wants();
        v.event(
            &json!({ "event": "_detail", "game": GAME, "message": "Court Vision isn't answering" }),
        );
        assert_eq!(v.wants(), [Want::Again("detail", 0, 4_000)]);
        let s = screen(&v, 130, 30);
        assert!(
            s.contains("couldn't read the lines: Court Vision isn't"),
            "{s}"
        );
        v.event(&json!({ "event": "_again", "game": GAME, "what": "detail" }));
        assert_eq!(v.wants(), [Want::Detail(0)]);
        say(&mut v, "_detail", detail("final", "settled"));
        assert!(!screen(&v, 130, 30).contains("couldn't"));
    }

    #[test]
    fn draws_in_any_size() {
        let mut views = vec![
            live(),
            night(vec![game(GAME, "SAS", "DAL", "scheduled")], true),
        ];
        for v in &mut views {
            for focus in PANES {
                v.focus = focus;
                for picking in [false, true] {
                    v.picking = picking;
                    for (w, h) in [
                        (1, 1),
                        (43, 7),
                        (44, 8),
                        (54, 11),
                        (54, 46),
                        (60, 12),
                        (61, 13),
                        (79, 15),
                        (80, 16),
                        (80, 20),
                        (80, 24),
                        (99, 31),
                        (109, 50),
                        (110, 14),
                        (110, 21),
                        (130, 40),
                        (171, 60),
                        (172, 13),
                        (230, 11),
                        (172, 28),
                        (240, 70),
                    ] {
                        let s = screen(v, w, h);
                        if w >= MIN_COLS && h >= MIN_ROWS {
                            assert!(s.contains("q close"), "{w}×{h} {focus:?}\n{s}");
                            assert!(v.seen.get() & focus.bit() != 0, "{w}×{h} {focus:?}\n{s}");
                        }
                    }
                }
            }
        }
    }
}
