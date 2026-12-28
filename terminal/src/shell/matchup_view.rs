//! The matchup view: your whole matchup on the screen, kept live. Both lineups spot against spot with
//! each player's line, the plays of every game their players are in told as one story, newest first,
//! and the week day by day (or, in a category league, the categories). Any day of the week opens in
//! it, and over it a player's season or his game.
//!
//! Like the game view it reaches nothing itself: its command (`game.rs`) asks for what it wants and
//! hands it each answer and each push of the live wire. A push changes the lines and the plays at
//! once. The points, by the league's own scoring, are the server's: a push with a line of one of the
//! matchup's players, or a game's end, has the matchup read again, as `matchup --watch` does.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line as Row, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use serde_json::{json, Value};
use unicode_width::UnicodeWidthStr;

use super::cmds::{num as points, pts, signed};
use super::data::{
    Category, DayKind, DayPts, DaySide, Leader, Man, MatchDay, MatchRow, MatchupRead, SeatGroup,
    StatLine, TeamWeek,
};
use super::dime::epoch_seconds;
use super::find::{Find, Took, Typed};
use super::full::{
    answer, bold, cut, draw_find, draw_keys, empty, found, frame, picker, spans, strip, tabs,
    toggled, wide, Call, Log, Reading, Reads, Then, Wire, TICK_MS,
};
use super::game_view::{
    stage, stands, BoxLine, Col, Detail, GameView, Moment, COLS, DROPS, NAME_W,
};
use super::paths::Where;
use super::plays::{
    clock_text, hang, lines_of, now, period_name, said, team_of, Change, Game, Keep, Kind, Line,
    Look, Night, People, Person, Play, Plays, Side, KEPT,
};
use super::print::{self, dim, initial, plain};
use super::team::{ago, borrowed, brief, stat, week_words, OLD};
use super::watch;
use crate::data::{PlayerStats, ViewInput};
use crate::generated::live::LiveSheet;
use crate::view::{
    fit_sides, num, too_small, Flow, Key, Screen, StatsView, ACCENT, DOWN, FORM, MUTED, SOFT, TEXT,
    UP,
};

/// A matchup read this few seconds ago is as new as the stream that just came up.
const FRESH_S: i64 = 5;

// ---------------------------------------------------------------------------
// What is held
// ---------------------------------------------------------------------------

/// A game of a day's night.
#[derive(Debug, Clone, Default)]
struct Tracked {
    game: Game,
    log: Log,
    /// Its own read, for the lines, where nothing pushes them.
    lines: Reading,
    /// Whose lines were pushed since that read was asked for: newer than what it brings.
    newer: HashSet<i64>,
}

impl Tracked {
    fn new(game: Game) -> Tracked {
        Tracked {
            game,
            ..Default::default()
        }
    }

    fn id(&self) -> Option<&str> {
        self.game.game_id.as_deref()
    }

    fn on(&self) -> bool {
        self.game.status == "in_progress"
    }

    fn over(&self) -> bool {
        self.game.status == "final"
    }
}

/// A day of the matchup.
#[derive(Debug, Clone, Default)]
struct Day {
    /// Whose games are its own ("2026-12-22").
    date: String,
    /// "Tue 12/22"
    label: String,
    kind: DayKind,
    /// Its points as the week had them, until its own read says.
    week: [DayPts; 2],
    spots: Option<MatchDay>,
    read: Reading,
    /// When it was last asked for.
    asked: i64,
    /// Something was pushed while another day was on screen.
    stale: bool,
    games: Vec<Tracked>,
    night: Reading,
    /// The players' lines, by NBA id.
    lines: HashMap<i64, BoxLine>,
    /// What the last push that changed a line changed.
    lit: HashSet<(i64, Col)>,
}

impl Day {
    /// Who the matchup is between: everyone in the day's spots, and on the way there or today the
    /// rosters as they stand (`rosters`).
    fn people(&self, rosters: &People) -> People {
        let mut people = match self.kind {
            DayKind::Today => rosters.clone(),
            _ if self.spots.is_none() => rosters.clone(),
            _ => People::new(),
        };
        for (man, mine) in watch::men(self.spots.as_ref()) {
            let side = if mine { Side::Yours } else { Side::Theirs };
            let name = man.player.name.clone();
            if let Some(id) = man.player.nba_id {
                people.insert(id, Person { name, side });
            }
        }
        people
    }

    /// Those whose points count that day.
    fn starters(&self) -> HashSet<i64> {
        let counting = watch::men(self.spots.as_ref()).filter(|(m, _)| m.counts);
        counting.filter_map(|(m, _)| m.player.nba_id).collect()
    }

    /// One side's points: its day's read, else the week's.
    fn side(&self, side: usize) -> DayPts {
        match &self.spots {
            Some(d) => {
                let s = [&d.you, &d.opp][side];
                DayPts {
                    actual: s.actual,
                    projected: s.projected,
                }
            }
            None => self.week[side].clone(),
        }
    }
}

/// The spots listed: an empty bench or IR spot on both sides says nothing.
fn listed(d: &MatchDay) -> Vec<&MatchRow> {
    let says = |r: &&MatchRow| r.group == SeatGroup::Active || r.you.is_some() || r.opp.is_some();
    d.rows.iter().filter(says).collect()
}

fn man(r: &MatchRow, side: usize) -> Option<&Man> {
    [&r.you, &r.opp][side].as_ref()
}

/// The game a player's day names, among the night's: "@LAL 7:30P" is the Lakers'.
fn against(m: &Man) -> Option<&'static str> {
    let text = &m.game.as_ref()?.text;
    let opponent = text.split_whitespace().next()?.trim_start_matches('@');
    team_of(opponent).map(|t| t.code)
}

fn line_of(id: i64, name: &str, fpts: Option<f64>, l: &StatLine) -> BoxLine {
    BoxLine {
        player_id: id,
        player_name: name.into(),
        min: l.min.unwrap_or(0.0),
        fpts: fpts.unwrap_or(0.0),
        pts: l.pts,
        reb: l.reb,
        ast: l.ast,
        stl: l.stl,
        blk: l.blk,
        tov: l.tov,
        fgm: l.fgm,
        fga: l.fga,
        fg3m: l.fg3m,
        ftm: l.ftm,
        fta: l.fta,
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Lineups,
    Plays,
    Week,
}

const PANES: [Pane; 3] = [Pane::Lineups, Pane::Plays, Pane::Week];

/// Whose plays are listed.
#[derive(Debug, Clone, PartialEq)]
enum Who {
    /// Everyone's on either roster.
    All,
    /// Those of the players whose points count.
    Starters,
    Whose(Side),
    Player(i64, String),
}

/// What is open over the matchup, until it is closed.
enum Over {
    Season(Box<StatsView>),
    Game(Box<GameView>),
}

/// Where a play is among all the games': when it happened, its game and its place in it.
type At = (i64, usize, i64);

/// A row of the plays' list.
struct Item {
    line: Line,
    at: At,
    /// Its (first) play.
    id: i64,
}

impl Item {
    fn first(&self) -> Option<&Play> {
        match &self.line {
            Line::Play { play, .. } => Some(play),
            Line::Subs { plays, .. } => plays.first(),
            _ => None,
        }
    }
}

/// What opens the view: the team's week, tonight's games, and the day asked for.
pub(super) struct Opened {
    pub(super) team: i64,
    pub(super) week: Rc<TeamWeek>,
    pub(super) tonight: Night,
    /// The day of the week to open on (None: today).
    pub(super) day: Option<usize>,
    /// Sample data: its players are real, its days and their lines made up.
    pub(super) demo: bool,
    pub(super) look: Look,
}

pub(super) struct MatchupView {
    team: i64,
    demo: bool,
    look: Look,
    /// The score, the chance and the categories, as last read of any day.
    now: Option<MatchupRead>,
    names: [String; 2],
    days: Vec<Day>,
    at: usize,
    /// The day tonight's games are of: what is pushed is about it.
    live: Option<usize>,
    /// Both rosters as they stand, and the NBA team each player is on.
    rosters: People,
    clubs: HashMap<i64, &'static str>,
    wire: Wire,
    ticking: bool,
    /// Matchup reads asked for, and the newest that came back.
    asked: u64,
    heard: u64,
    /// Whose points the last push changed, and by how much.
    news: Vec<(String, bool, f64)>,
    focus: Pane,
    /// The spot the cursor is on, and whose (0 you, 1 them).
    row: usize,
    side: usize,
    kinds: Vec<Kind>,
    picking: bool,
    who: Who,
    /// What the plays are searched for (`/`).
    typed: Typed,
    /// The play the cursor is on, by its game and its id (None: the newest, whichever it is).
    play: Option<(usize, i64)>,
    /// The first play on screen, as last drawn (None: the newest).
    top: Cell<Option<At>>,
    /// The panels on screen, as last drawn (a bit each, in the order of [`PANES`]).
    seen: Cell<u8>,
    /// The plays listed, until something changes them.
    list: RefCell<Option<Rc<Vec<Item>>>>,
    over: Option<Over>,
    /// The player whose season is being read.
    opening: Option<(i64, String)>,
    /// What the last key couldn't do, until the next.
    said: Option<String>,
    calls: Vec<Call>,
}

impl MatchupView {
    pub(super) fn new(open: Opened) -> MatchupView {
        let Opened {
            team,
            week,
            tonight,
            day,
            demo,
            look,
        } = open;
        let mut rosters = People::new();
        let mut clubs = HashMap::new();
        let mut espn: HashMap<i64, (i64, &str)> = HashMap::new();
        for p in &week.players {
            let Some(id) = p.nba_id else { continue };
            if let Some(t) = p.team.as_deref().and_then(team_of) {
                clubs.insert(id, t.code);
            }
            if let Some(e) = p.espn_id {
                espn.insert(e, (id, &p.name));
            }
            let side = match p.place() {
                Where::Roster => Side::Yours,
                Where::Opp => Side::Theirs,
                Where::Fa | Where::Nba => continue,
            };
            let name = p.name.clone();
            rosters.entry(id).or_insert(Person { name, side });
        }
        let days: Vec<Day> = week
            .days
            .iter()
            .map(|d| Day {
                date: d.date.clone(),
                label: d.label.clone(),
                kind: d.kind,
                week: [d.you.clone(), d.opp.clone()],
                ..Default::default()
            })
            .collect();
        let today = days.iter().position(|d| d.kind == DayKind::Today);
        // The sample's week is another one, so its today is told by tonight's games.
        let live = if demo {
            today
        } else {
            days.iter().position(|d| d.date == tonight.date)
        };
        let next = || days.iter().position(|d| d.kind == DayKind::Future);
        let at = day.or(today).or_else(next);
        let at = at.unwrap_or(days.len().saturating_sub(1));
        let on = tonight.games.iter().any(|g| g.status != "final");
        let mut view = MatchupView {
            team,
            demo,
            look,
            now: None,
            names: [week.you.name.clone(), week.opp.name.clone()],
            days,
            at,
            live,
            rosters,
            clubs,
            wire: if on && live.is_some() {
                Wire::Away
            } else {
                Wire::None
            },
            ticking: false,
            asked: 0,
            heard: 0,
            news: vec![],
            focus: Pane::Lineups,
            row: 0,
            side: 0,
            kinds: vec![],
            picking: false,
            who: Who::All,
            typed: Typed::default(),
            play: None,
            top: Cell::new(None),
            seen: Cell::new(u8::MAX),
            list: RefCell::new(None),
            over: None,
            opening: None,
            said: None,
            calls: vec![],
        };
        if let Some(day) = today.map(|i| &mut view.days[i]) {
            for t in &week.tonight {
                if let (Some((id, name)), Some(l)) = (espn.get(&t.espn_id), &t.line) {
                    day.lines.insert(*id, line_of(*id, name, t.fpts, l));
                }
            }
        }
        if let Some(i) = live {
            view.take_night(i, tonight);
        }
        view.need();
        view
    }

    /// "Paint Beasts v Splash Dept."
    pub(super) fn title(&self) -> String {
        format!("{} v {}", self.names[0], self.names[1])
    }

    /// The games to follow, when some are still to be played.
    pub(super) fn follows(&self) -> Option<Vec<String>> {
        let day = &self.days[self.live.filter(|_| self.wire != Wire::None)?];
        let ids = day.games.iter().filter_map(|g| g.game.game_id.clone());
        Some(ids.collect())
    }

    /// The matchup as last read, for the line the view leaves in the terminal.
    pub(super) fn last(&self) -> Option<&MatchupRead> {
        self.now.as_ref()
    }

    fn day(&self) -> &Day {
        &self.days[self.at]
    }

    // ---- what is read ----

    fn read_day(&mut self, i: usize) {
        let day = &mut self.days[i];
        if day.read.ask() {
            day.stale = false;
            day.asked = now();
            self.asked += 1;
            self.calls.push(Call::new(
                "terminal",
                json!({ "teamId": self.team, "what": "matchup", "query": { "day": i } }),
                json!({ "event": "_matchup", "day": i, "n": self.asked }),
            ));
        }
    }

    fn read_night(&mut self, i: usize) {
        let day = &mut self.days[i];
        if day.night.ask() {
            // Tonight's are asked for as tonight's: they come with their scores as they stand.
            let date = (self.live != Some(i)).then_some(&day.date);
            self.calls.push(Call::new(
                "games",
                json!({ "date": date }),
                json!({ "event": "_games", "day": i }),
            ));
        }
    }

    fn read_plays(&mut self, i: usize, g: usize) {
        let game = &mut self.days[i].games[g];
        if game.log.ask() {
            self.calls.push(Call::new(
                "game_plays",
                json!({ "date": game.game.game_date, "gameId": game.game.game_id }),
                json!({ "event": "_log", "day": i, "game": game.game.game_id }),
            ));
        }
    }

    fn read_lines(&mut self, i: usize, g: usize) {
        let game = &mut self.days[i].games[g];
        if game.lines.ask() {
            game.newer.clear();
            self.calls.push(Call::new(
                "game_detail",
                json!({ "date": game.game.game_date, "gameId": game.game.game_id }),
                json!({ "event": "_lines", "day": i, "game": game.game.game_id }),
            ));
        }
    }

    /// Asks again for what failed, once `ms` have passed.
    fn retry(&mut self, ms: u32, what: &str, i: usize, game: Option<&str>) {
        self.calls.push(Call::new(
            "sleep",
            json!({ "ms": ms }),
            json!({ "event": "_retry", "what": what, "day": i, "game": game }),
        ));
    }

    /// Asks for whatever the day on screen is missing. The plays wait for its spots, so that turning
    /// past a day reads little.
    fn need(&mut self) {
        let i = self.at;
        let Some(day) = self.days.get(i) else { return };
        let unread = |r: &Reading| !r.done && !r.out && r.failed.is_none();
        let (spots, night) = (unread(&day.read) || day.stale, unread(&day.night));
        let known = day.spots.is_some() || day.kind == DayKind::Today;
        if spots {
            self.read_day(i);
        }
        // The sample's other days are of a week that wasn't.
        if self.demo && self.live != Some(i) {
            return;
        }
        if night {
            self.read_night(i);
        }
        if !known {
            return;
        }
        let ours = self.ours(i);
        let pushed = self.live == Some(i) && matches!(self.wire, Wire::Away | Wire::Up);
        for g in ours {
            let game = &self.days[i].games[g];
            if stage(&game.game.status) < 2 {
                continue;
            }
            let plays = unread(&game.log.read) || (game.log.stale && !game.log.read.out);
            let lines = !pushed && !self.demo && unread(&game.lines);
            if plays {
                self.read_plays(i, g);
            }
            if lines {
                self.read_lines(i, g);
            }
        }
    }

    /// Whom a player's day has him against. The sample's games are made up, so nobody there.
    fn against(&self, m: &Man) -> Option<&'static str> {
        against(m).filter(|_| !self.demo)
    }

    /// A day's games with a player of the matchup's in them, by their place in the night.
    fn ours(&self, i: usize) -> Vec<usize> {
        let day = &self.days[i];
        // Known by who he plays that day: the team he is on now may not be the one he was on then.
        let mut told: HashSet<i64> = HashSet::new();
        let mut teams: HashSet<&str> = HashSet::new();
        for (m, _) in watch::men(day.spots.as_ref()) {
            if let Some(t) = self.against(m) {
                teams.insert(t);
                told.extend(m.player.nba_id);
            }
        }
        let people = day.people(&self.rosters);
        let rest = people.keys().filter(|id| !told.contains(id));
        teams.extend(rest.filter_map(|id| self.clubs.get(id)));
        let has = |g: &Tracked| g.id().is_some() && teams.iter().any(|t| g.game.has(t));
        let games = day.games.iter().enumerate();
        games.filter(|(_, g)| has(g)).map(|(n, _)| n).collect()
    }

    fn game_at(&self, i: usize, id: Option<&str>) -> Option<usize> {
        let games = &self.days.get(i)?.games;
        games.iter().position(|g| id.is_some() && g.id() == id)
    }

    /// Reads what is live again: nothing says what changed while nothing was pushed.
    fn catch_up(&mut self) {
        let i = self.at;
        if self.days.get(i).is_none() {
            return;
        }
        if now() - self.day().asked >= FRESH_S {
            self.read_day(i);
        }
        let Some(live) = self.live else { return };
        if live != i {
            self.days[live].stale = true;
        }
        if self.wire == Wire::Up {
            return;
        }
        self.read_night(live);
        for g in self.ours(live) {
            if self.days[live].games[g].on() {
                self.read_plays(live, g);
                if !self.demo {
                    self.read_lines(live, g);
                }
            }
        }
    }

    /// While nothing is pushed, what is live is read on a timer.
    fn tick(&mut self) {
        let over = |d: &Day| d.night.done && d.games.iter().all(Tracked::over);
        let waits = self.live.is_some_and(|i| !over(&self.days[i]));
        if self.ticking || !waits || !matches!(self.wire, Wire::Away | Wire::Ended) {
            return;
        }
        self.ticking = true;
        self.calls.push(Call::new(
            "sleep",
            json!({ "ms": TICK_MS }),
            json!({ "event": "_beat" }),
        ));
    }

    /// A night's games, over what is held of them.
    fn take_night(&mut self, i: usize, night: Night) {
        let day = &mut self.days[i];
        for g in night.games {
            match day.games.iter_mut().find(|h| h.game.game_id == g.game_id) {
                Some(h) if stage(&g.status) >= stage(&h.game.status) => h.game = g,
                Some(_) => {}
                None => day.games.push(Tracked::new(g)),
            }
        }
        day.night.back();
    }

    /// An answer, or a push.
    fn take(&mut self, e: &Value) {
        if let Some(Over::Game(over)) = &mut self.over {
            over.event(e);
        }
        let i = e["day"].as_u64().map_or(usize::MAX, |i| i as usize);
        let game = self.game_at(i, e["game"].as_str());
        match e["event"].as_str().unwrap_or("") {
            "_up" => {
                self.wire = Wire::Up;
                let games = self.live.map(|i| &mut self.days[i].games);
                for g in games.into_iter().flatten() {
                    if !g.log.held.r#final {
                        g.log.lapsed();
                    }
                }
                self.catch_up();
            }
            "_lost" => {
                self.wire = Wire::Away;
                self.tick();
            }
            "_ended" if self.wire != Wire::None => {
                self.wire = Wire::Ended;
                self.catch_up();
                self.tick();
            }
            "_beat" => {
                self.ticking = false;
                if self.wire != Wire::Up {
                    self.catch_up();
                    self.tick();
                }
            }
            what @ ("snapshot" | "lines" | "final") => {
                if let Ok(sheet) = serde_json::from_value::<LiveSheet>(e["data"].clone()) {
                    self.sheet(sheet, what);
                }
            }
            "plays" => {
                if let Ok(change) = serde_json::from_value::<Change>(e["data"].clone()) {
                    self.change(change);
                }
            }
            "_matchup" if i < self.days.len() => {
                match answer::<MatchupRead>(e) {
                    Ok(read) => {
                        let again = self.days[i].read.back();
                        self.matchup(i, e["n"].as_u64().unwrap_or(0), read);
                        if again {
                            self.read_day(i);
                        }
                    }
                    Err(why) => {
                        if let Some(ms) = self.days[i].read.failed(why) {
                            self.retry(ms, "matchup", i, None);
                        }
                    }
                }
                self.relist();
            }
            "_games" if i < self.days.len() => match answer::<Night>(e) {
                Ok(night) => {
                    self.take_night(i, night);
                    self.relist();
                }
                Err(why) => {
                    if let Some(ms) = self.days[i].night.failed(why) {
                        self.retry(ms, "games", i, None);
                    }
                }
            },
            "_log" => {
                let Some(g) = game else { return };
                let read = answer::<Option<Plays>>(e).map(Option::unwrap_or_default);
                match self.days[i].games[g].log.back(read) {
                    Then::Nothing => {}
                    Then::Ask => self.read_plays(i, g),
                    Then::Later(ms) => self.retry(ms, "log", i, e["game"].as_str()),
                }
                self.relist();
            }
            "_lines" => {
                let Some(g) = game else { return };
                match answer::<Detail>(e) {
                    Ok(d) => {
                        let day = &mut self.days[i];
                        let settled = d.settled();
                        let newer = &day.games[g].newer;
                        let read = d.lines.into_iter().map(|l| (l.player_id, l));
                        let read = read.filter(|(id, _)| settled || !newer.contains(id));
                        day.lines.extend(read);
                        if day.games[g].lines.back() {
                            self.read_lines(i, g);
                        }
                    }
                    Err(why) => {
                        if let Some(ms) = self.days[i].games[g].lines.failed(why) {
                            self.retry(ms, "lines", i, e["game"].as_str());
                        }
                    }
                }
                // The names in them are searched too.
                self.relist();
            }
            "_retry" if i < self.days.len() => match (e["what"].as_str(), game) {
                (Some("matchup"), _) => self.read_day(i),
                (Some("games"), _) => self.read_night(i),
                (Some("log"), Some(g)) => self.read_plays(i, g),
                (Some("lines"), Some(g)) => self.read_lines(i, g),
                _ => {}
            },
            "_season" => {
                let id = e["id"].as_i64();
                let Some((_, name)) = self.opening.take_if(|(i, _)| Some(*i) == id) else {
                    return;
                };
                match answer::<Option<PlayerStats>>(e) {
                    Ok(Some(stats)) => {
                        let input = ViewInput { stats, pos: None };
                        self.over = Some(Over::Season(Box::new(StatsView::new(input))));
                    }
                    Ok(None) => self.said = Some(format!("no stats stored for {name}")),
                    Err(why) => self.said = Some(why),
                }
            }
            _ => {}
        }
        self.need();
    }

    /// A day of the matchup as read; the score is the newest read's, whatever its day.
    fn matchup(&mut self, i: usize, n: u64, mut read: MatchupRead) {
        let spots = read.day.take();
        // Each asks for a day by its place in the week, so an answer about another isn't taken.
        if let Some(d) = spots.filter(|d| d.index == i) {
            let day = &mut self.days[i];
            if day.kind == DayKind::Today && day.spots.is_some() {
                let news = watch::changed(day.spots.as_ref(), Some(&d));
                if !news.is_empty() {
                    self.news = news;
                }
            }
            day.spots = Some(d);
        }
        if n >= self.heard {
            self.heard = n;
            self.names = [read.you.name.clone(), read.opp.name.clone()];
            self.now = Some(read);
        }
    }

    /// The night's sheet, or what changed of it.
    fn sheet(&mut self, sheet: LiveSheet, what: &str) {
        let Some(i) = self.live else { return };
        let day = &mut self.days[i];
        let tonight = day.games.first().map(|g| g.game.game_date.clone());
        if tonight.is_none_or(|d| d != sheet.game_date) {
            return;
        }
        for g in &sheet.games {
            let is = |h: &&mut Tracked| h.id() == Some(&g.game_id);
            if let Some(h) = day.games.iter_mut().find(is) {
                stands(&mut h.game, &Moment::from(g));
            }
        }
        // The sample's lines are its own.
        if self.demo {
            return;
        }
        let people = day.people(&self.rosters);
        let ours = sheet.lines.into_iter().map(BoxLine::from);
        let ours = ours.filter(|l| people.contains_key(&l.player_id));
        let mut lit = HashSet::new();
        let mut touched = false;
        for l in ours {
            touched = true;
            let id = l.player_id;
            if let Some(g) = day
                .games
                .iter_mut()
                .find(|g| g.id() == l.game_id.as_deref())
            {
                g.newer.insert(id);
            }
            let was = day.lines.get(&id);
            let cols = COLS.iter().filter(|c| **c != Col::Name && **c != Col::Fpts);
            let new = cols.filter(|c| was.is_none_or(|w| c.text(w) != c.text(&l)));
            lit.extend(new.map(|c| (id, *c)));
            day.lines.insert(id, l);
        }
        // What the stream opens with is how it stands, not a change.
        if what == "snapshot" {
            day.lit.clear();
        } else if !lit.is_empty() {
            day.lit = lit;
        }
        if (touched && what == "lines") || what == "final" {
            if i != self.at {
                self.days[i].stale = true;
            }
            // Whatever day is on screen, the score over it moved.
            self.read_day(self.at);
        }
    }

    /// A pushed change to a game's plays.
    fn change(&mut self, change: Change) {
        let Some(i) = self.live else { return };
        let Some(g) = self.game_at(i, Some(&change.game_id)) else {
            return;
        };
        let game = &mut self.days[i].games[g];
        // The plays can be ahead of the sheet: the game has begun.
        if stage(&game.game.status) < 2 && !change.plays.is_empty() {
            game.game.status = "in_progress".into();
        }
        if game.log.change(change, i == self.at) {
            self.read_plays(i, g);
        }
        self.relist();
    }

    // ---- what is listed ----

    fn relist(&self) {
        self.list.take();
    }

    /// Which plays are listed; `kinds` of whoever is picked.
    fn keep(&self, kinds: Vec<Kind>) -> Keep {
        let mut people = self.day().people(&self.rosters);
        match &self.who {
            Who::All => {}
            Who::Starters => {
                let starters = self.day().starters();
                people.retain(|id, _| starters.contains(id));
            }
            Who::Whose(side) => people.retain(|_, m| m.side == *side),
            Who::Player(id, name) => {
                let person = Person {
                    name: name.clone(),
                    side: Side::Asked,
                };
                people = [(*id, person)].into();
            }
        }
        Keep {
            kinds,
            team: None,
            theirs_only: true,
            people,
            find: self.find(),
        }
    }

    /// What the plays are searched for. The box scores have the players' whole names, and the matchup
    /// its own before they are read.
    fn find(&self) -> Find {
        let people = self.day().people(&self.rosters);
        let ours = people.iter().map(|(id, m)| (*id, m.name.as_str()));
        let lines = self.day().lines.values();
        let all = lines.map(|l| (l.player_id, l.player_name.as_str()));
        Find::new(&self.typed.text, all.chain(ours))
    }

    /// Every play of the day's games held, whoever's.
    fn plays(&self) -> Vec<&Play> {
        let games = self.ours(self.at).into_iter();
        let games = games.map(|g| &self.day().games[g].log.held.plays);
        games.flatten().collect()
    }

    /// The plays listed, newest first: all the games' in the order they happened. In a game they keep
    /// the league's order, which its clock can disagree with by seconds.
    fn items(&self) -> Rc<Vec<Item>> {
        if let Some(list) = &*self.list.borrow() {
            return list.clone();
        }
        let keep = self.keep(self.kinds.clone());
        let mut items: Vec<Item> = vec![];
        for g in self.ours(self.at) {
            let mut last = 0;
            let mut when: HashMap<i64, i64> = HashMap::new();
            let mut kept = vec![];
            for p in &self.day().games[g].log.held.plays {
                let at = p.happened_at.as_deref().and_then(epoch_seconds);
                last = last.max(at.unwrap_or(0));
                if keep.takes(p) {
                    when.insert(p.play_id, last);
                    kept.push((p.clone(), false));
                }
            }
            for line in lines_of(g, false, kept) {
                let mut item = Item {
                    line,
                    at: (0, g, 0),
                    id: 0,
                };
                let Some((id, position)) = item.first().map(|p| (p.play_id, p.position)) else {
                    continue;
                };
                item.id = id;
                item.at = (when.get(&id).copied().unwrap_or(0), g, position);
                items.push(item);
            }
        }
        items.sort_by_key(|i| Reverse(i.at));
        let items = Rc::new(items);
        self.list.replace(Some(items.clone()));
        items
    }

    /// The spot's player the cursor is on.
    fn picked(&self) -> Option<&Man> {
        let rows = listed(self.day().spots.as_ref()?);
        man(
            rows.get(self.row.min(rows.len().checked_sub(1)?))?,
            self.side,
        )
    }

    /// The player the cursor is on, by NBA id: a spot's, or whose play it is.
    fn him(&self) -> Option<(i64, String)> {
        match self.focus {
            Pane::Lineups => {
                let m = self.picked()?;
                Some((m.player.nba_id?, m.player.name.clone()))
            }
            Pane::Plays => {
                let items = self.items();
                let p = self.on(&items).and_then(|i| items[i].first())?;
                let id = p.player_id?;
                let whole = self.day().people(&self.rosters).remove(&id);
                Some((id, whole.map(|m| m.name).or(p.player.clone())?))
            }
            Pane::Week => None,
        }
    }

    /// The place in the list of the play the cursor is on.
    fn on(&self, items: &[Item]) -> Option<usize> {
        let at = self.play.and_then(|(g, id)| {
            let is = |i: &Item| i.at.1 == g && i.id == id;
            items.iter().position(is)
        });
        at.or((!items.is_empty()).then_some(0))
    }

    // ---- keys ----

    fn cycle(&mut self, back: bool) {
        let i = PANES.iter().position(|p| *p == self.focus).unwrap_or(0);
        let n = PANES.len();
        self.focus = PANES[(i + if back { n - 1 } else { 1 }) % n];
    }

    /// Puts another day on screen, `by` days on.
    fn turn(&mut self, by: isize) {
        let last = self.days.len().saturating_sub(1);
        let to = self.at.saturating_add_signed(by).min(last);
        if to == self.at {
            return;
        }
        self.at = to;
        if matches!(self.who, Who::Player(..)) {
            self.who = Who::All;
        }
        self.listed_anew(false);
        self.need();
    }

    fn walk_plays(&mut self, by: isize) {
        let items = self.items();
        if let Some(at) = self.on(&items) {
            let to = at.saturating_add_signed(by).min(items.len() - 1);
            self.play = (to > 0).then(|| (items[to].at.1, items[to].id));
        }
    }

    fn walk(&mut self, by: isize) {
        match self.focus {
            Pane::Lineups => {
                let rows = self.day().spots.as_ref().map_or(0, |d| listed(d).len());
                let to = self.row.min(rows.saturating_sub(1));
                self.row = to.saturating_add_signed(by).min(rows.saturating_sub(1));
            }
            Pane::Plays => self.walk_plays(by),
            Pane::Week => self.turn(by),
        }
    }

    /// Other plays are listed: from the newest, and (with `show`) where they can be seen.
    fn listed_anew(&mut self, show: bool) {
        self.play = None;
        self.top.set(None);
        self.relist();
        if show && self.seen.get() & bit(Pane::Plays) == 0 {
            self.focus = Pane::Plays;
        }
    }

    fn next_who(&mut self) {
        let all = [
            Who::All,
            Who::Starters,
            Who::Whose(Side::Yours),
            Who::Whose(Side::Theirs),
        ];
        let i = all.iter().position(|w| *w == self.who);
        self.who = all[i.map_or(0, |i| (i + 1) % all.len())].clone();
        self.listed_anew(true);
    }

    /// Opens the game the cursor's player is in, or whose play it is on.
    fn open_game(&mut self) {
        let day = self.day();
        let of = match self.focus {
            Pane::Lineups => {
                let Some(m) = self.picked() else { return };
                let club = m.player.nba_id.and_then(|id| self.clubs.get(&id).copied());
                let in_it = |t: Option<&str>| {
                    let has = |g: &Tracked| t.is_some_and(|t| g.game.has(t));
                    day.games.iter().position(has)
                };
                let game = in_it(self.against(m)).or_else(|| in_it(club));
                game.ok_or_else(|| (m.player.name.clone(), day.night.done || self.demo))
            }
            Pane::Plays => {
                let items = self.items();
                let Some(i) = self.on(&items) else { return };
                Ok(items[i].at.1)
            }
            Pane::Week => return,
        };
        let at = match of {
            Ok(at) => at,
            Err((name, read)) => {
                let who = initial(&name);
                self.said = Some(match read {
                    // The sample's games are made up; those that open are tonight's.
                    true if self.demo => format!("no real game tonight for {who}"),
                    true => format!("no game {} for {who}", day.label),
                    false => "the night's games aren't read yet".into(),
                });
                return;
            }
        };
        let games = day.games.iter().map(|g| g.game.clone()).collect();
        let game = &day.games[at].game;
        let night = Night {
            date: game.game_date.clone(),
            games,
            ..Default::default()
        };
        let follow = self.live == Some(self.at) && self.wire != Wire::None;
        let people = day.people(&self.rosters);
        let him = self.him().and_then(|(id, name)| {
            let club = self.clubs.get(&id).copied();
            Some((club.filter(|c| game.has(c))?, id, name))
        });
        let mut view = GameView::new(night, at, follow, people, self.look.clone());
        if follow {
            view.joined(self.wire);
        }
        if let Some((club, id, name)) = him {
            view.point(club, id, &name);
        }
        self.calls.push(Call::title(view.title()));
        self.over = Some(Over::Game(Box::new(view)));
    }

    fn pressed(&mut self, key: Key) -> Flow {
        self.said = None;
        match self.typed.key(key) {
            Took::No => {}
            took => {
                self.focus = Pane::Plays;
                if took == Took::Anew {
                    self.listed_anew(true);
                }
                return Flow::Go;
            }
        }
        let far = isize::MAX;
        match key {
            Key::Char('q') => return Flow::Quit,
            Key::Esc if self.picking => self.picking = false,
            Key::Esc if self.typed.asks() => {
                self.typed.clear();
                self.listed_anew(true);
            }
            Key::Esc => return Flow::Quit,
            Key::Tab => self.cycle(false),
            Key::BackTab => self.cycle(true),
            Key::Char('[') => self.turn(-1),
            Key::Char(']') => self.turn(1),
            Key::Up | Key::Char('k') => self.walk(-1),
            Key::Down | Key::Char('j') => self.walk(1),
            Key::Char('u') => self.walk(-10),
            Key::Char('d') => self.walk(10),
            Key::Home | Key::Char('g') => self.walk(-far),
            Key::End | Key::Char('G') => self.walk(far),
            Key::Left | Key::Char('h') if self.focus == Pane::Lineups => self.side = 0,
            Key::Right | Key::Char('l') if self.focus == Pane::Lineups => self.side = 1,
            Key::Char('f') => {
                self.picking = !self.picking;
                self.focus = Pane::Plays;
            }
            Key::Char('0') => {
                self.kinds.clear();
                self.listed_anew(true);
            }
            Key::Char(c @ '1'..='9') => {
                self.kinds = toggled(&self.kinds, c);
                self.picking = true;
                self.listed_anew(true);
            }
            Key::Char('t') => self.next_who(),
            Key::Char('p') => {
                let already = |id: i64| matches!(self.who, Who::Player(p, _) if p == id);
                self.who = match self.him() {
                    Some((id, name)) if !already(id) => Who::Player(id, name),
                    _ => Who::All,
                };
                self.listed_anew(true);
            }
            Key::Char('o') => self.open_game(),
            Key::Enter => {
                if let Some((id, name)) = self.him() {
                    self.opening = Some((id, name));
                    self.calls.push(Call::new(
                        "stats",
                        json!({ "nbaId": id }),
                        json!({ "event": "_season", "id": id }),
                    ));
                }
            }
            Key::Left | Key::Right => {}
            Key::Backspace | Key::BackWord | Key::BackAll | Key::Char(_) => {}
        }
        Flow::Go
    }
}

fn bit(pane: Pane) -> u8 {
    1 << PANES.iter().position(|p| *p == pane).unwrap_or(0)
}

impl Reads for MatchupView {
    fn calls(&mut self) -> Vec<Call> {
        let mut calls = std::mem::take(&mut self.calls);
        if let Some(Over::Game(over)) = &mut self.over {
            calls.extend(over.calls());
        }
        calls
    }

    fn event(&mut self, e: &Value) {
        self.take(e);
    }
}

impl Screen for MatchupView {
    fn key(&mut self, key: Key) -> Flow {
        let flow = match &mut self.over {
            Some(Over::Season(v)) => v.key(key),
            Some(Over::Game(v)) => v.key(key),
            None if self.opening.is_some() && key == Key::Esc => {
                self.opening = None;
                return Flow::Go;
            }
            None => return self.pressed(key),
        };
        // It is closed back to the matchup.
        if flow == Flow::Quit {
            if matches!(self.over, Some(Over::Game(_))) {
                self.calls.push(Call::title(self.title()));
            }
            self.over = None;
        }
        Flow::Go
    }

    fn asks(&self) -> bool {
        let over = matches!(&self.over, Some(Over::Game(v)) if v.asks());
        over || !self.calls.is_empty()
    }

    fn typing(&self) -> bool {
        match &self.over {
            Some(Over::Game(v)) => v.typing(),
            Some(Over::Season(_)) => false,
            None => self.typed.open,
        }
    }

    fn draw(&self, f: &mut Frame) {
        match &self.over {
            Some(Over::Season(v)) => return v.draw(f),
            Some(Over::Game(v)) => return v.draw(f),
            None => {}
        }
        if too_small(f) {
            return;
        }
        let area = f.area();
        let days = u16::from(area.height >= 16);
        let head = if area.height >= 20 { 2 } else { 1 };
        let panes = self.place(Rect {
            height: area.height - days - head - 1,
            ..area
        });
        let tabs = u16::from(panes.len() < PANES.len());
        let [days, head, tabs, body, keys] = Layout::vertical([
            Constraint::Length(days),
            Constraint::Length(head),
            Constraint::Length(tabs),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);
        self.draw_days(f, days);
        if head.height == 2 {
            self.draw_board(f, head);
        } else {
            self.draw_head(f, head);
        }
        self.draw_tabs(f, tabs);
        let mut seen = 0;
        for (pane, area) in self.place(body) {
            seen |= bit(pane);
            match pane {
                Pane::Lineups => self.draw_lineups(f, area),
                Pane::Plays => self.draw_plays(f, area),
                Pane::Week if self.by_category() => self.draw_categories(f, area),
                Pane::Week => self.draw_week(f, area),
            }
        }
        self.seen.set(seen);
        self.draw_keys(f, keys);
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

/// Two panels go side by side from this width: the plays and the week under the lineups, or on a low
/// screen one of them beside the lineups. From the second all three do.
const TWO_ACROSS: u16 = 100;
const THREE_ACROSS: u16 = 200;
/// Rows the plays are worth drawing in.
const PLAYS_ROWS: u16 = 8;
/// A game as the lineups say it: "@GSW 10:00P", "@SAS Q2 7:48".
const GAME_W: u16 = 13;
const PTS_W: u16 = 6;
/// The spot between the two sides: "◂ PG ▸".
const SPOT_W: u16 = 6;
/// A score beside its play: "SAS 101 DAL 99".
const SCORE_W: usize = 15;

/// How the lineups are laid out: a side's name, its game when there is room, and the columns.
struct Sides {
    name: u16,
    game: bool,
    cols: Vec<Col>,
}

/// What a panel `width` wide shows of each side. The points always; then his game, then his line, the
/// same columns first as in a box score.
fn sides(width: u16) -> Sides {
    let half = width.saturating_sub(SPOT_W) / 2;
    // The cursor's mark goes before the name.
    let mut name = half.saturating_sub(1 + PTS_W);
    let game = name >= NAME_W + GAME_W;
    let mut cols: Vec<Col> = vec![];
    if game {
        name -= GAME_W;
        let mut first: Vec<Col> = COLS.to_vec();
        first.retain(|c| !matches!(c, Col::Name | Col::Fpts) && !DROPS.contains(c));
        first.extend(DROPS.iter().rev());
        for c in first {
            if name < NAME_W + c.width() {
                break;
            }
            name -= c.width();
            cols.push(c);
        }
        cols.sort_by_key(|c| COLS.iter().position(|x| x == c));
    }
    Sides { name, game, cols }
}

/// "Wembanyama", "Jackson Jr.": a name where not even an initial fits.
fn last_name(full: &str) -> &str {
    full.split_once(' ').map_or(full, |(_, last)| last)
}

/// Names in `w` columns: whole where they all fit, else by the initial, else the last name alone.
fn fitted<'a>(names: impl Iterator<Item = &'a str> + Clone, w: u16) -> fn(&str) -> String {
    if names.clone().all(|n| n.width() <= w as usize) {
        |n| n.to_string()
    } else if w >= NAME_W {
        initial
    } else {
        |n| last_name(n).to_string()
    }
}

/// The points of a player's day: green while he plays, gray while they are only expected or don't
/// count.
fn points_style(m: &Man) -> Style {
    let on = m.game.as_ref().is_some_and(|g| g.state == "live");
    if m.points.is_none() || m.projected || !m.counts {
        Style::new().fg(MUTED)
    } else if on {
        bold(UP)
    } else {
        bold(TEXT)
    }
}

fn game_style(state: &str) -> Style {
    Style::new().fg(match state {
        "live" => UP,
        "out" => FORM,
        "dnp" | "final" | "none" => MUTED,
        _ => SOFT,
    })
}

/// "3 on · 2 to play": what of a side's day is still to come.
fn left(s: &DaySide) -> Option<String> {
    let mut parts = vec![];
    if s.live > 0 {
        parts.push(format!("{} on", s.live));
    }
    if s.to_play > 0 {
        parts.push(format!("{} to play", s.to_play));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl MatchupView {
    fn by_category(&self) -> bool {
        self.now.as_ref().is_some_and(|m| !m.categories.is_empty())
    }

    /// The rows the lineups need, with their head, their frame and the line of the cursor's player.
    fn lineup_rows(&self) -> u16 {
        let rows = self.day().spots.as_ref().map_or(13, |d| listed(d).len());
        rows as u16 + 4
    }

    fn week_rows(&self) -> u16 {
        match &self.now {
            Some(m) if self.by_category() => m.categories.len() as u16 + 3,
            _ => self.days.len() as u16 + 5,
        }
    }

    /// Where each panel goes. Those that don't fit aren't there; the one the keys go to always is.
    fn place(&self, body: Rect) -> Vec<(Pane, Rect)> {
        let (w, h) = (body.width, body.height);
        let (lineups, week) = (self.lineup_rows(), self.week_rows());
        let other = if self.focus == Pane::Week {
            Pane::Week
        } else {
            Pane::Plays
        };
        let across = |area: Rect, a: Constraint, b: Constraint| -> [Rect; 2] {
            Layout::horizontal([a, b]).areas(area)
        };
        let down = |area: Rect, a: Constraint, b: Constraint| -> [Rect; 2] {
            Layout::vertical([a, b]).areas(area)
        };
        // The lineups as wide as the screen, so that a player's whole line fits.
        if w >= TWO_ACROSS && h >= lineups + PLAYS_ROWS {
            let [top, low] = down(body, Constraint::Length(lineups), Constraint::Fill(1));
            let [plays, week] = across(low, Constraint::Fill(1), Constraint::Length(40));
            return vec![
                (Pane::Lineups, top),
                (Pane::Plays, plays),
                (Pane::Week, week),
            ];
        }
        if w >= THREE_ACROSS {
            let [left, rest] = across(body, Constraint::Fill(1), Constraint::Length(104));
            let [plays, week] = across(rest, Constraint::Fill(1), Constraint::Length(40));
            return vec![
                (Pane::Lineups, left),
                (Pane::Plays, plays),
                (Pane::Week, week),
            ];
        }
        if w >= TWO_ACROSS {
            let [left, side] = across(body, Constraint::Fill(4), Constraint::Fill(3));
            return vec![(Pane::Lineups, left), (other, side)];
        }
        // One panel under another, as many as there is room for.
        if h >= lineups + week + PLAYS_ROWS {
            let [top, rest] = down(body, Constraint::Length(lineups), Constraint::Fill(1));
            let [plays, low] = down(rest, Constraint::Fill(1), Constraint::Length(week));
            return vec![
                (Pane::Lineups, top),
                (Pane::Plays, plays),
                (Pane::Week, low),
            ];
        }
        if h >= lineups + PLAYS_ROWS {
            let [top, low] = down(body, Constraint::Length(lineups), Constraint::Fill(1));
            return vec![(Pane::Lineups, top), (other, low)];
        }
        vec![(self.focus, body)]
    }

    /// The days of the week, the one on screen lit and today's marked.
    fn draw_days(&self, f: &mut Frame, area: Rect) {
        if area.height == 0 {
            return;
        }
        let of = |(i, d): (usize, &Day)| {
            let here = i == self.at;
            let style = if here {
                bold(ACCENT)
            } else {
                Style::new().fg(SOFT)
            };
            let mut cell = vec![Span::styled(if here { "▸" } else { " " }, style)];
            // "Tue 12/22": the day alone, where they don't all fit with their dates.
            let whole = usize::from(area.width) >= 13 * self.days.len();
            let day = d.label.split(' ').next().unwrap_or(&d.label);
            let text = if whole { &d.label } else { day };
            cell.push(Span::styled(text.to_string(), style));
            if d.kind == DayKind::Today {
                cell.push(Span::styled("●", Style::new().fg(UP)));
            }
            cell.push(Span::raw(" "));
            cell
        };
        let all = self.days.iter().enumerate().map(of).collect();
        f.render_widget(strip(all, self.at, area.width), area);
    }

    /// A side's score: its points, or the categories it leads.
    fn score(&self, side: usize) -> String {
        let Some(m) = &self.now else {
            return "…".into();
        };
        match &m.record {
            Some(r) => [r.won, r.lost][side].to_string(),
            None => pts([&m.you, &m.opp][side].now),
        }
    }

    /// A side's name and score: yours in your players' color, theirs in theirs, the one in front lit.
    fn lit(&self, side: usize) -> [Style; 2] {
        let ahead = self.now.as_ref().is_none_or(|m| match &m.record {
            Some(r) => [r.won >= r.lost, r.lost >= r.won][side],
            None => {
                let (you, opp) = (m.you.now.unwrap_or(0.0), m.opp.now.unwrap_or(0.0));
                [you >= opp, opp >= you][side]
            }
        });
        let name = Style::new().fg([ACCENT, FORM][side]);
        match ahead {
            true => [name.add_modifier(Modifier::BOLD), bold(TEXT)],
            false => [name, Style::new().fg(SOFT)],
        }
    }

    /// "62% to win".
    fn chance(&self) -> Option<Span<'static>> {
        let c = self.now.as_ref()?.chance?;
        let color = if c >= 0.5 { UP } else { DOWN };
        let text = format!("{}% to win", (c * 100.0).round());
        Some(Span::styled(text, bold(color)))
    }

    /// The week, and how old the score is once it is.
    fn week_and_age(&self) -> Vec<Span<'static>> {
        let Some(m) = &self.now else { return vec![] };
        let quiet = Style::new().fg(MUTED);
        let mut out = vec![Span::styled(week_words(&m.week), quiet)];
        if let Some(r) = m.record.as_ref().filter(|r| r.tied > 0) {
            out.insert(0, Span::styled(format!("{} tied · ", r.tied), quiet));
        }
        if m.age > OLD {
            let text = format!(" · read {} ago", ago(m.age));
            out.push(Span::styled(text, Style::new().fg(FORM)));
        }
        out
    }

    /// The score, a row a side: what it has, where it is headed, and the games it has left.
    fn draw_board(&self, f: &mut Frame, area: Rect) {
        let rows: [Rect; 2] = Layout::vertical([Constraint::Length(1); 2]).areas(area);
        let most = (area.width as usize).saturating_sub(24).min(30);
        let name_w = self.names.iter().map(|n| n.width()).max().unwrap_or(0);
        let name_w = name_w.min(most);
        let quiet = Style::new().fg(MUTED);
        let soft = Style::new().fg(SOFT);
        // How much a row says, the most first: both say as much as fits in either.
        let row = |side: usize, much: u8| {
            let [name, score] = self.lit(side);
            let mut left = vec![
                Span::styled(format!(" {}", cut(&self.names[side], name_w)), name),
                Span::styled(format!("{:>9}", self.score(side)), score),
            ];
            let sides = self.now.as_ref().map(|m| [&m.you, &m.opp][side]);
            if let Some(p) = sides.and_then(|s| s.projected).filter(|_| much > 0) {
                let word = ["", "  proj ", "   projected "][much as usize];
                left.extend([Span::styled(word, quiet), Span::styled(pts(Some(p)), soft)]);
            }
            if let Some(s) = sides.filter(|_| much > 1) {
                left.push(Span::styled(format!("   {}", s.left), soft));
                left.push(Span::styled(" left to play", quiet));
            }
            left
        };
        let rights = [
            self.chance().into_iter().collect::<Vec<_>>(),
            self.week_and_age(),
        ];
        let fits = |much: &u8| {
            let row = |side: usize| wide(&row(side, *much)) + wide(&rights[side]) + 2;
            row(0).max(row(1)) <= area.width as usize
        };
        let much = [2, 1, 0].into_iter().find(fits);
        for (side, (at, right)) in rows.into_iter().zip(rights).enumerate() {
            // On the narrowest, the chance and the week give way.
            f.render_widget(Row::from(row(side, much.unwrap_or(0))), at);
            if much.is_some() {
                let right = [right, vec![Span::raw(" ")]].concat();
                f.render_widget(Row::from(right).alignment(Alignment::Right), at);
            }
        }
    }

    /// The same in one line, for a short screen.
    fn draw_head(&self, f: &mut Frame, area: Rect) {
        let line = |name_w: usize| {
            let mut line = vec![];
            for side in 0..2 {
                let [name, score] = self.lit(side);
                let text = cut(&self.names[side], name_w.min(self.names[side].width()));
                line.push(Span::styled(format!(" {text} "), name));
                line.push(Span::styled(self.score(side), score));
                line.push(Span::raw(" "));
            }
            line
        };
        let chance: Vec<Span> = self.chance().into_iter().collect();
        let gap = || Span::raw(" ");
        let mut long = chance.clone();
        if let (Some(m), false) = (&self.now, chance.is_empty()) {
            if m.you.projected.is_some() {
                let text = format!(
                    " · projected {} v {}",
                    pts(m.you.projected),
                    pts(m.opp.projected)
                );
                long.push(Span::styled(text, Style::new().fg(MUTED)));
            }
        }
        long.push(gap());
        let mut short = chance;
        short.push(gap());
        let whole = line(usize::MAX);
        // The names give way before the scores do.
        let spare = |right: &[Span]| {
            let scores = wide(&whole) - self.names.iter().map(|n| n.width()).sum::<usize>();
            (area.width as usize).saturating_sub(scores + wide(right) + 1) / 2
        };
        let (tight, bare) = (line(spare(&short).max(8)), line(spare(&[])));
        let (l, r) = fit_sides(
            area.width,
            &[
                (&whole, &long),
                (&whole, &short),
                (&tight, &short),
                (&bare, &[]),
            ],
        );
        f.render_widget(Row::from(l), area);
        f.render_widget(Row::from(r).alignment(Alignment::Right), area);
    }

    fn draw_tabs(&self, f: &mut Frame, area: Rect) {
        if area.height == 0 {
            return;
        }
        let names = PANES.map(|p| {
            let name = match p {
                Pane::Lineups => "Lineups",
                Pane::Plays => "Plays",
                Pane::Week if self.by_category() => "Categories",
                Pane::Week => "Week",
            };
            (name.to_string(), p == self.focus)
        });
        f.render_widget(tabs(names.into()), area);
    }

    /// Whose day it is and how it goes, for the lineups' frame: as much as fits, yours then theirs.
    fn lineup_title(&self, width: u16) -> [Vec<Span<'static>>; 2] {
        let day = self.day();
        let quiet = Style::new().fg(MUTED);
        let name = [
            Span::styled("You ", bold(ACCENT)),
            Span::styled("Them ", bold(FORM)),
        ];
        let side = |side: usize, much: u8| {
            let p = day.side(side);
            let mut out = vec![name[side].clone()];
            match day.kind {
                DayKind::Past => {
                    let text = pts(p.actual.or(p.projected));
                    out.push(Span::styled(text, bold(TEXT)));
                }
                DayKind::Today => {
                    let text = pts(Some(p.actual.unwrap_or(0.0)));
                    out.push(Span::styled(text, bold(TEXT)));
                    if much > 0 {
                        out.push(Span::styled(format!(" of {}", pts(p.projected)), quiet));
                    }
                }
                DayKind::Future | DayKind::Unknown => {
                    out.push(Span::styled(pts(p.projected), Style::new().fg(SOFT)));
                    if much > 0 {
                        out.push(Span::styled(" projected", quiet));
                    }
                }
            }
            let spots = day.spots.as_ref().map(|d| [&d.you, &d.opp][side]);
            let left = spots.filter(|_| day.kind != DayKind::Past).and_then(left);
            if let Some(left) = left.filter(|_| much > 1) {
                out.push(Span::styled(format!(" · {left}"), quiet));
            }
            out
        };
        // Which day, for a screen with no line of days to say it.
        let dated = |mut you: Vec<Span<'static>>, day_name: &str| {
            you.insert(0, Span::styled(format!("{day_name} · "), quiet));
            you
        };
        let short = day.label.split(' ').next().unwrap_or(&day.label);
        let ways = [
            [dated(side(0, 2), &day.label), side(1, 2)],
            [dated(side(0, 1), &day.label), side(1, 1)],
            [dated(side(0, 1), short), side(1, 1)],
            [dated(side(0, 0), short), side(1, 0)],
        ];
        let fits = |w: &&[Vec<Span>; 2]| wide(&w[0]) + wide(&w[1]) + 10 <= width as usize;
        ways.iter().find(fits).unwrap_or(&ways[3]).clone()
    }

    /// Both lineups around their spots: name, game, line and points on your side, mirrored on theirs.
    fn draw_lineups(&self, f: &mut Frame, area: Rect) {
        let day = self.day();
        let lit = self.focus == Pane::Lineups;
        let [you, them] = self.lineup_title(area.width);
        let block = frame(lit, you, them, area.width);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let Some(spots) = &day.spots else {
            let why = match &day.read.failed {
                Some(why) => format!("couldn't read the lineups: {why}"),
                None if day.read.out => "reading the lineups…".into(),
                None => "no lineups to show for this day".into(),
            };
            return empty(f, inner, &why);
        };
        let rows = listed(spots);
        let look = sides(inner.width);
        let men = || rows.iter().flat_map(|r| [r.you.as_ref(), r.opp.as_ref()]);
        let short = fitted(men().flatten().map(|m| m.player.name.as_str()), look.name);
        let quiet = Style::new().fg(MUTED);
        // The head, where there is room for one, and under the spots the cursor's player whole.
        let head = u16::from(inner.height >= 7);
        let whole = look.cols.len() + 2 == COLS.len();
        let more = match inner.height {
            _ if whole => 0,
            10.. if inner.width < 64 => 2,
            5.. => 1,
            _ => 0,
        };
        let [head, list, more] = Layout::vertical([
            Constraint::Length(head),
            Constraint::Fill(1),
            Constraint::Length(more),
        ])
        .areas(inner);
        if head.height > 0 {
            f.render_widget(Row::from(lineup_head(&look)), head);
        }
        let room = list.height as usize;
        let at = self.row.min(rows.len().saturating_sub(1));
        let start = if at < room { 0 } else { at + 1 - room };
        let mut drawn = vec![];
        for (i, r) in rows.iter().enumerate().skip(start).take(room) {
            let half = |side: usize| {
                let here = lit && i == at && side == self.side;
                self.half(man(r, side), side, here, &look, short)
            };
            let slot = Style::new().fg(if r.group == SeatGroup::Active {
                TEXT
            } else {
                MUTED
            });
            let (l, t) = match r.edge {
                Some(Leader::You) => ("◂", " "),
                Some(Leader::Opp) => (" ", "▸"),
                _ => (" ", " "),
            };
            let mut line = half(0);
            line.extend([
                Span::styled(l, Style::new().fg(UP)),
                Span::styled(format!("{:^4}", r.slot), slot),
                Span::styled(t, Style::new().fg(DOWN)),
            ]);
            line.extend(half(1));
            drawn.push(Row::from(line));
        }
        // Whose spots are today's, not the day's own.
        if let Some(why) = borrowed(spots).filter(|_| drawn.len() < room) {
            drawn.push(Row::styled(format!(" {why}"), quiet));
        }
        f.render_widget(Paragraph::new(drawn), list);
        if more.height > 0 {
            let says = self.picked().map(|m| self.whole(m)).unwrap_or_default();
            let says = Paragraph::new(Row::from(says));
            f.render_widget(says.wrap(ratatui::widgets::Wrap { trim: true }), more);
        }
    }

    /// A side of a spot.
    fn half(
        &self,
        m: Option<&Man>,
        side: usize,
        here: bool,
        look: &Sides,
        short: fn(&str) -> String,
    ) -> Vec<Span<'static>> {
        let mark = Span::styled(if here { "▸" } else { " " }, bold(ACCENT));
        let name_w = look.name as usize;
        let quiet = Style::new().fg(MUTED);
        let Some(m) = m else {
            let rest: u16 = look.cols.iter().map(|c| c.width()).sum::<u16>() + PTS_W;
            let rest = rest + if look.game { GAME_W } else { 0 };
            let open = Span::styled(cut("(open)", name_w), quiet);
            let rest = Span::raw(" ".repeat(rest as usize));
            return match side {
                0 => vec![mark, open, rest],
                _ => vec![rest, mark, open],
            };
        };
        let id = m.player.nba_id.unwrap_or(0);
        let state = m.game.as_ref().map_or("none", |g| g.state.as_str());
        let idle = state == "none" || !m.counts;
        let mut style = Style::new().fg(match (idle, side) {
            (true, _) => MUTED,
            (false, 0) => ACCENT,
            (false, _) => FORM,
        });
        if here {
            style = bold(if idle { TEXT } else { [ACCENT, FORM][side] });
        }
        let mut name = vec![mark];
        // Out is on his game already ("@LAL OUT"); a doubt isn't.
        let doubt = m.health.as_deref().filter(|_| state != "out").map(brief);
        let doubt = doubt.map(|d| format!(" {d}")).filter(|d| {
            let room = name_w.saturating_sub(d.width());
            short(&m.player.name).width().min(NAME_W as usize) <= room
        });
        let doubt_w = doubt.as_ref().map_or(0, |d| d.width());
        let text = short(&m.player.name);
        match doubt {
            Some(d) => {
                let text = cut(&text, text.width().min(name_w - doubt_w));
                let pad = name_w - doubt_w - text.width();
                name.push(Span::styled(text, style));
                name.push(Span::styled(d, Style::new().fg(FORM)));
                name.push(Span::raw(" ".repeat(pad)));
            }
            None => name.push(Span::styled(cut(&text, name_w), style)),
        }
        let mut game = vec![];
        if look.game {
            let text = m.game.as_ref().map_or("", |g| g.text.as_str());
            let text = cut(text, GAME_W as usize - 1);
            game.push(Span::styled(format!(" {text}"), game_style(state)));
        }
        let day = self.day();
        let played = matches!(state, "live" | "final");
        let line = day.lines.get(&id).filter(|_| played);
        let mut cols = vec![];
        for c in &look.cols {
            let w = c.width() as usize;
            let (text, style) = match line {
                None => (String::new(), quiet),
                Some(l) if day.lit.contains(&(id, *c)) => (c.text(l), bold(UP)),
                Some(l) if c.value(l) == 0.0 => (c.text(l), quiet),
                Some(l) => (c.text(l), Style::new().fg(if here { TEXT } else { SOFT })),
            };
            cols.push(Span::styled(format!("{text:>w$}"), style));
        }
        let w = PTS_W as usize;
        let scored = Span::styled(format!("{:>w$}", points(m.points, 1)), points_style(m));
        match side {
            0 => [name, game, cols, vec![scored]].concat(),
            _ => [vec![scored], cols, game, name].concat(),
        }
    }

    /// The cursor's player in a line: what the columns have no room for.
    fn whole(&self, m: &Man) -> Vec<Span<'static>> {
        let quiet = Style::new().fg(MUTED);
        let soft = Style::new().fg(SOFT);
        let mut out = vec![
            Span::raw(" "),
            Span::styled(m.player.name.clone(), bold([ACCENT, FORM][self.side])),
        ];
        let mut say = |text: String, style: Style| {
            out.push(Span::styled(" · ", quiet));
            out.push(Span::styled(text, style));
        };
        let state = m.game.as_ref().map_or("none", |g| g.state.as_str());
        match &m.game {
            Some(g) => say(g.text.clone(), game_style(state)),
            None => say("no game".into(), quiet),
        }
        if let Some(h) = m.health.as_ref().filter(|_| state != "out") {
            say(h.clone(), Style::new().fg(FORM));
        }
        let line = m.player.nba_id.and_then(|id| self.day().lines.get(&id));
        match line.filter(|_| matches!(state, "live" | "final")) {
            Some(l) => {
                let mut said = vec![];
                for (n, what) in [
                    (l.pts, "pts"),
                    (l.reb, "reb"),
                    (l.ast, "ast"),
                    (l.stl, "stl"),
                    (l.blk, "blk"),
                    (l.tov, "to"),
                ] {
                    said.push(format!("{} {what}", num(n)));
                }
                said.push(format!("{} fg", Col::Fg.text(l)));
                said.push(format!("{} ft", Col::Ft.text(l)));
                said.push(format!("{} 3pm", num(l.fg3m)));
                said.push(format!("{} min", num(l.min)));
                say(said.join(", "), soft);
            }
            None if m.projected && m.points.is_some() => {
                say(format!("{} projected", points(m.points, 1)), soft);
            }
            None => {}
        }
        out
    }

    /// The week day by day: each side's points and who took it, then the score and where it is
    /// headed. The cursor is the day on screen.
    fn draw_week(&self, f: &mut Frame, area: Rect) {
        let lit = self.focus == Pane::Week;
        let title = vec![Span::styled("Week", bold(TEXT))];
        let block = frame(lit, title, vec![], area.width);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let quiet = Style::new().fg(MUTED);
        let row = |mark: Span<'static>, label: String, style: [Style; 3], p: [Option<f64>; 2]| {
            let by = p[0].zip(p[1]).map(|(a, b)| a - b);
            let (text, color) = match by {
                Some(by) if by > 0.05 => (signed(by), UP),
                Some(by) if by < -0.05 => (signed(by), DOWN),
                Some(_) => ("even".into(), MUTED),
                None => (String::new(), MUTED),
            };
            let by = if style[1].fg == Some(MUTED) {
                MUTED
            } else {
                color
            };
            Row::from(vec![
                mark,
                Span::styled(cut(&label, 11), style[0]),
                Span::styled(format!("{:>8}", pts(p[0])), style[1]),
                Span::styled(format!("{:>8}", pts(p[1])), style[2]),
                Span::styled(format!("{text:>9}"), Style::new().fg(by)),
            ])
        };
        let mut rows = vec![];
        for (i, d) in self.days.iter().enumerate() {
            let here = i == self.at;
            let [you, opp] = [d.side(0), d.side(1)];
            let mark = Span::styled(if here { "▸" } else { " " }, bold(ACCENT));
            let label = match here {
                true => bold(ACCENT),
                false => Style::new().fg(SOFT),
            };
            // What is only expected is gray.
            let (numbers, p) = match d.kind {
                DayKind::Future | DayKind::Unknown => (quiet, [you.projected, opp.projected]),
                DayKind::Past => {
                    let of = |p: DayPts| p.actual.or(p.projected);
                    (Style::new().fg(TEXT), [of(you), of(opp)])
                }
                DayKind::Today => {
                    let of = |p: DayPts| Some(p.actual.unwrap_or(0.0));
                    (Style::new().fg(UP), [of(you), of(opp)])
                }
            };
            rows.push(row(mark, d.label.clone(), [label, numbers, numbers], p));
        }
        let mut foot = vec![];
        if let Some(m) = &self.now {
            let blank = || Span::raw(" ");
            let head = Style::new().fg(TEXT);
            let now = [m.you.now, m.opp.now];
            foot.push(row(
                blank(),
                "so far".into(),
                [head, bold(TEXT), bold(TEXT)],
                now,
            ));
            let to = [m.you.projected, m.opp.projected];
            let soft = Style::new().fg(SOFT);
            foot.push(row(blank(), "projected".into(), [soft; 3], to));
        }
        let head = Row::styled(
            format!(" {:<11}{:>8}{:>8}{:>9}", "DAY", "YOU", "THEM", "+/−"),
            quiet,
        );
        // The score stays; the days scroll with the cursor over it.
        let head_h = u16::from(inner.height >= 6);
        let foot_h = if inner.height >= 5 {
            foot.len() as u16
        } else {
            0
        };
        let days_h = inner
            .height
            .saturating_sub(head_h + foot_h)
            .min(rows.len() as u16);
        let [head_at, days, foot_at] = Layout::vertical([
            Constraint::Length(head_h),
            Constraint::Length(days_h),
            Constraint::Length(foot_h),
        ])
        .areas(inner);
        let start = (self.at + 1).saturating_sub(days_h as usize);
        rows.drain(..start.min(rows.len()));
        if head_h > 0 {
            f.render_widget(head, head_at);
        }
        f.render_widget(Paragraph::new(rows), days);
        f.render_widget(Paragraph::new(foot), foot_at);
    }

    /// A category league's: each category, who leads it in green (you) or red (them).
    fn draw_categories(&self, f: &mut Frame, area: Rect) {
        let lit = self.focus == Pane::Week;
        let all: &[Category] = self.now.as_ref().map_or(&[], |m| &m.categories);
        let ahead = all.iter().any(|c| c.projected);
        let title = vec![Span::styled("Categories", bold(TEXT))];
        let quiet = Style::new().fg(MUTED);
        let right = match ahead {
            true => vec![Span::styled("gray: projected", quiet)],
            false => vec![],
        };
        let block = frame(lit, title, right, area.width);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let mut rows = vec![Row::styled(
            format!(" {:<6}{:>8}{:>8}", "CAT", "YOU", "THEM"),
            quiet,
        )];
        for c in all {
            let plain = Style::new().fg(if c.projected { MUTED } else { SOFT });
            let (you, opp, word) = match c.leader {
                Some(Leader::You) => (bold(UP), plain, "you"),
                Some(Leader::Opp) => (plain, bold(DOWN), "them"),
                _ => (plain, plain, "tied"),
            };
            let mut row = vec![
                Span::styled(format!(" {:<6}", c.label), plain),
                Span::styled(format!("{:>8}", stat(c, c.you)), you),
                Span::styled(format!("{:>8}", stat(c, c.opp)), opp),
                Span::styled(format!("  {word}"), quiet),
            ];
            if c.lower_is_better {
                row.push(Span::styled(" · fewer", quiet));
            }
            rows.push(Row::from(row));
        }
        if rows.len() > inner.height as usize {
            rows.remove(0);
        }
        f.render_widget(Paragraph::new(rows), inner);
    }

    /// What the plays are narrowed to: "scoring · the lineups".
    fn narrowed(&self) -> Option<String> {
        let mut says: Vec<String> = vec![];
        if !self.kinds.is_empty() {
            says.push(said(&self.kinds, "and"));
        }
        match &self.who {
            Who::All => {}
            Who::Starters => says.push("in the lineups".into()),
            Who::Whose(Side::Theirs) => says.push("their players".into()),
            Who::Whose(_) => says.push("your players".into()),
            Who::Player(_, name) => says.push(initial(name)),
        }
        if self.typed.asks() {
            says.push(format!("\"{}\"", self.typed.text.trim()));
        }
        (!says.is_empty()).then(|| says.join(" · "))
    }

    /// Why no play is listed.
    fn no_plays(&self) -> String {
        let day = self.day();
        if self.demo && self.live != Some(self.at) {
            return "the sample's players have plays only today: tonight's real ones".into();
        }
        let games: Vec<&Tracked> = self.ours(self.at).iter().map(|g| &day.games[*g]).collect();
        let begun = || games.iter().filter(|g| stage(&g.game.status) > 1);
        let failed = begun().find_map(|g| g.log.read.failed.clone());
        if let Some(why) = failed.or(day.night.failed.clone()) {
            return format!("couldn't read the plays: {why}");
        }
        if !day.night.done || (day.spots.is_none() && !day.read.done) {
            return "reading the games…".into();
        }
        if games.is_empty() && self.demo {
            return "none of the sample's players has a real game tonight".into();
        }
        if games.is_empty() {
            return "nobody in this matchup has a game this day".into();
        }
        if begun().next().is_none() {
            return "the plays come here as they happen".into();
        }
        if begun().any(|g| !g.log.read.done) {
            return "reading the plays…".into();
        }
        let what = match self.kinds.as_slice() {
            [] => "plays".into(),
            kinds => said(kinds, "or"),
        };
        let whose = match &self.who {
            Who::All => "your players or theirs",
            Who::Starters => "anyone in the lineups",
            Who::Whose(Side::Theirs) => "their players",
            Who::Whose(_) => "your players",
            Who::Player(_, name) => name,
        };
        format!("no {what} by {whose}{}", self.find().said())
    }

    fn draw_plays(&self, f: &mut Frame, area: Rect) {
        let lit = self.focus == Pane::Plays;
        let width = area.width.saturating_sub(2);
        let picks = match self.picking {
            true => picker(&self.kinds, |k| self.keep(k), &self.plays(), width),
            false => vec![],
        };
        let room = (area.height.saturating_sub(2) as usize).saturating_sub(picks.len());
        let items = self.items();
        let people = self.day().people(&self.rosters);
        let on = self.on(&items);
        let find = self.find();
        let row = |i: usize| self.item(&items[i], width, (&people, &find), lit && on == Some(i));
        // The rows on screen hold their place while plays come in over them, and follow the cursor.
        let mut start = match self.top.get() {
            Some(top) => items.partition_point(|i| i.at > top),
            None => 0,
        };
        if let Some(c) = on {
            // Each takes a row or more; where the picker leaves none, the cursor's holds the place.
            start = start.min(c).max((c + 1).saturating_sub(room.max(1)));
            while start < c && (start..=c).map(|i| row(i).len()).sum::<usize>() > room {
                start += 1;
            }
            if self.play.is_none() {
                start = 0;
            }
        }
        self.top.set((start > 0).then(|| items[start].at));

        let mut title = vec![Span::styled("Plays", bold(TEXT))];
        if let Some(what) = self.narrowed() {
            title.push(Span::styled(format!(" · {what}"), Style::new().fg(ACCENT)));
        }
        if self.demo {
            title.push(Span::styled(
                " · tonight's real games",
                Style::new().fg(MUTED),
            ));
        }
        let right = if start > 0 {
            let newer = format!("↑ {start} newer");
            vec![Span::styled(newer, Style::new().fg(FORM))]
        } else {
            let on = self.ours(self.at).into_iter();
            let on = on.filter(|g| self.day().games[*g].on()).count();
            let games = format!("{on} game{} on", if on == 1 { "" } else { "s" });
            match on {
                0 => vec![],
                _ => vec![Span::styled(games, Style::new().fg(MUTED))],
            }
        };
        let block = frame(lit, title, right, area.width);
        let [picks_at, inner] =
            Layout::vertical([Constraint::Length(picks.len() as u16), Constraint::Fill(1)])
                .areas(block.inner(area));
        f.render_widget(block, area);
        f.render_widget(Paragraph::new(picks), picks_at);
        if items.is_empty() {
            return empty(f, inner, &self.no_plays());
        }
        let mut rows: Vec<Row> = vec![];
        for i in start..items.len() {
            if rows.len() >= room {
                break;
            }
            rows.extend(row(i));
        }
        rows.truncate(room);
        f.render_widget(Paragraph::new(rows), inner);
    }

    /// A row of the plays' list, wrapped under itself: when in its game, whose ball, what happened,
    /// and that game's score where it moved.
    fn item(
        &self,
        item: &Item,
        width: u16,
        (people, find): (&People, &Find),
        here: bool,
    ) -> Vec<Row<'static>> {
        let Some(first) = item.first() else {
            return vec![];
        };
        let game = &self.day().games[item.at.1].game;
        let mut body = match &item.line {
            Line::Subs { plays, .. } => self.look.subs(plays, people),
            _ => self.look.words(first, people),
        };
        // His name reads in his side's color.
        let side = first.player_id.and_then(|id| people.get(&id));
        if let (Some(Side::Theirs), Some(name)) = (side.map(|m| m.side), body.first_mut()) {
            name.style = name.style.fg(FORM);
        }
        body = find.mark(body);
        // "14 pts" stays on one row.
        for i in 1..body.len() {
            if body[i].text == " " && body[i - 1].text.parse::<i64>().is_ok() {
                body[i].text = KEPT.into();
            }
        }
        let score = (first.points > 0).then(|| {
            format!(
                "{} {} {} {}",
                game.away_team, first.away_score, game.home_team, first.home_score
            )
        });
        // Beside the words where there is room for a column of its own.
        let beside = width >= 58;
        if let (Some(score), false) = (&score, beside) {
            body.push(dim(" · "));
            body.push(plain(score.replace(' ', &KEPT.to_string())));
        }
        let mark = if here { print::acc("▸") } else { plain(" ") };
        let lead = vec![
            mark,
            dim(format!(
                "{:<3}{:>5} ",
                period_name(first.period),
                clock_text(&first.clock)
            )),
            print::mid(format!("{:<4}", first.team.as_deref().unwrap_or(""))),
        ];
        let room = if beside { SCORE_W as u16 + 1 } else { 0 };
        let rows = hang(lead, body, width.saturating_sub(room));
        let mut out: Vec<Row> = rows.iter().map(spans).collect();
        if let (Some(score), true, Some(row)) = (score, beside, out.first_mut()) {
            let gap = (width as usize).saturating_sub(wide(&row.spans) + score.width() + 1);
            row.push_span(Span::raw(" ".repeat(gap)));
            row.push_span(Span::styled(score, Style::new().fg(TEXT)));
        }
        out
    }

    /// What stands at the end of the last line: what is being read or couldn't be, whether the pushes
    /// come, and whose points they last changed.
    fn says(&self) -> Option<(String, Color)> {
        if let Some((_, name)) = &self.opening {
            return Some((format!("◌ reading {}…", initial(name)), FORM));
        }
        if let Some(said) = &self.said {
            return Some((said.clone(), FORM));
        }
        let day = self.day();
        let games = day.games.iter().flat_map(|g| [&g.log.read, &g.lines]);
        let mut reads = [&day.read, &day.night].into_iter().chain(games);
        if let Some(why) = reads.find_map(|r| r.failed.clone()) {
            return Some((format!("couldn't read it all: {why}"), FORM));
        }
        let live = self.live.map(|i| &self.days[i].games);
        let on = live.is_some_and(|g| g.iter().any(Tracked::on));
        let waits = live.is_some_and(|g| g.iter().any(|g| !g.over()));
        match &self.wire {
            Wire::Up if on => Some(match self.news.first() {
                Some((name, _, by)) => (format!("● {} {}", initial(name), signed(*by)), UP),
                None => ("● live".into(), UP),
            }),
            Wire::Away if waits => Some(("◌ connecting…".into(), FORM)),
            Wire::Ended if waits => Some(("◌ no stream: read every 30 s".into(), FORM)),
            _ => None,
        }
    }

    fn draw_keys(&self, f: &mut Frame, area: Rect) {
        if self.typed.open {
            let plays = self.plays();
            let (found, of) = found(self.keep(self.kinds.clone()), plays.iter().copied());
            return draw_find(f, area, &self.typed, found, of);
        }
        let mut keys: Vec<(&'static str, &'static str)> = match self.focus {
            Pane::Lineups => vec![
                ("↑↓←→", "player"),
                ("o", "his game"),
                ("⏎", "his season"),
                ("p", "his plays"),
                ("/", "search plays"),
            ],
            Pane::Plays if self.picking => {
                vec![("1-9", "kinds"), ("0", "every play"), ("f", "done")]
            }
            Pane::Plays => vec![
                ("↑↓", "play"),
                ("f", "filter"),
                ("/", "search"),
                ("t", "whose"),
                ("o", "its game"),
                ("p", "his plays"),
                ("⏎", "his season"),
            ],
            Pane::Week => vec![("↑↓", "day")],
        };
        keys.insert(1, ("⇥", "panel"));
        if self.focus != Pane::Week {
            keys.insert(3.min(keys.len()), ("[ ]", "day"));
        }
        if self.typed.asks() {
            keys.insert(0, ("esc", "clear search"));
        }
        draw_keys(f, area, keys, "close", self.says());
    }
}

/// The heads of the lineups' columns.
fn lineup_head(look: &Sides) -> Vec<Span<'static>> {
    let name = |n: &str| cut(n, look.name as usize + 1);
    let game = if look.game {
        cut(" GAME", GAME_W as usize)
    } else {
        String::new()
    };
    let cols: String = look
        .cols
        .iter()
        .map(|c| format!("{:>w$}", c.head(), w = c.width() as usize))
        .collect();
    let pts = format!("{:>w$}", "FPTS", w = PTS_W as usize);
    let spot = " ".repeat(SPOT_W as usize);
    let line = format!(
        "{}{game}{cols}{pts}{spot}{pts}{cols}{game}{}",
        name(" YOU"),
        name(" THEM")
    );
    vec![Span::styled(line, Style::new().fg(MUTED))]
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::full::tests::{keys, screen};
    use super::*;
    use crate::view::{MIN_COLS, MIN_ROWS};

    const WEMBY: i64 = 1641705;
    const CASTLE: i64 = 1642264;
    const FLAGG: i64 = 1642843;
    const CADE: i64 = 1630595;
    /// Wembanyama's and Flagg's, on; Cunningham's, over; one with nobody of the matchup's in it.
    const SAS_DAL: &str = "0022600400";
    const DET_BOS: &str = "0022600401";
    const CHI_MIA: &str = "0022600402";

    fn game(id: &str, away: &str, home: &str, status: &str) -> Value {
        json!({
            "game_id": id, "game_date": "2026-12-22", "away_team": away, "home_team": home,
            "away_score": if status == "scheduled" { None } else { Some(78) },
            "home_score": if status == "scheduled" { None } else { Some(71) },
            "status": status, "start_time_et": "19:30",
        })
    }

    pub(in crate::shell) fn tonight() -> Value {
        json!({ "date": "2026-12-22", "games": [
            game(SAS_DAL, "SAS", "DAL", "in_progress"),
            game(DET_BOS, "DET", "BOS", "final"),
            game(CHI_MIA, "CHI", "MIA", "in_progress"),
        ]})
    }

    fn player(name: &str, id: i64, team: &str, r#where: &str) -> Value {
        json!({
            "name": name, "team": team, "pos": "C", "nbaId": id, "espnId": id + 1,
            "where": r#where,
        })
    }

    /// Monday to Wednesday, on Tuesday.
    pub(in crate::shell) fn week() -> Value {
        let day = |i: usize, key: &str, label: &str, kind: &str, you: Value, opp: Value| {
            json!({
                "key": key, "label": label, "index": i, "today": kind == "today", "kind": kind,
                "date": format!("2026-12-{}", 21 + i), "you": you, "opp": opp,
            })
        };
        json!({
            "teamId": 7, "label": "Paint Beasts · week 10", "period": 10,
            "you": { "name": "Paint Beasts", "now": 400.0 },
            "opp": { "name": "Lvl. 9 Ogres", "now": 390.0 },
            "days": [
                day(0, "mon", "Mon 12/21", "past",
                    json!({ "actual": 210.5 }), json!({ "actual": 180.0 })),
                day(1, "tue", "Tue 12/22", "today",
                    json!({ "actual": 50.0, "projected": 190.0 }), json!({ "projected": 170.0 })),
                day(2, "wed", "Wed 12/23", "future",
                    json!({ "projected": 120.0 }), json!({ "projected": 140.0 })),
            ],
            "players": [
                player("Victor Wembanyama", WEMBY, "SAS", "roster"),
                player("Stephon Castle", CASTLE, "SAS", "roster"),
                player("Cooper Flagg", FLAGG, "DAL", "opp"),
                player("Cade Cunningham", CADE, "DET", "opp"),
                player("Kon Knueppel", 1642851, "CHI", "fa"),
            ],
            "tonight": [{
                "espnId": WEMBY + 1, "fpts": 52.0, "label": "@DAL Q3 7:23",
                "line": { "min": 28.0, "pts": 24.0, "reb": 11.0, "ast": 3.0, "blk": 4.0 },
            }],
        })
    }

    fn man(name: &str, id: i64, state: &str, text: &str, points: Option<f64>) -> Value {
        json!({
            "player": { "name": name, "nbaId": id, "espnId": id + 1 },
            "game": { "state": state, "text": text }, "points": points,
            "projected": state == "pre", "counts": true,
        })
    }

    /// The matchup as read on a day, with Wembanyama's points that day.
    pub(in crate::shell) fn matchup(day: usize, wemby: f64) -> Value {
        let (state, text) = [
            ("final", "@HOU final"),
            ("live", "@DAL Q3 7:23"),
            ("pre", "DEN 7:00P"),
        ][day];
        let kind = ["past", "today", "future"][day];
        let key = ["mon", "tue", "wed"][day];
        let label = ["Mon 12/21", "Tue 12/22", "Wed 12/23"][day];
        let mut castle = man("Stephon Castle", CASTLE, state, text, Some(30.0));
        castle["counts"] = json!(false);
        castle["health"] = json!("questionable");
        json!({
            "week": { "period": 10, "range": "Dec 21 – 27" },
            "you": { "name": "Paint Beasts", "now": 348.5 + wemby, "projected": 1412.5, "left": 21 },
            "opp": { "name": "Lvl. 9 Ogres", "now": 398.0, "projected": 1380.0, "left": 19 },
            "chance": 0.62, "age": 12, "categories": [], "record": null,
            "day": {
                "index": day, "key": key, "kind": kind,
                "label": label,
                "you": { "actual": wemby, "projected": 101.5, "live": 1, "done": 0, "toPlay": 0 },
                "opp": { "actual": 77.0, "projected": 95.0, "live": 1, "done": 1, "toPlay": 2 },
                "rows": [
                    { "slot": "C", "group": "active", "edge": "you",
                      "you": man("Victor Wembanyama", WEMBY, state, text, Some(wemby)),
                      "opp": man("Cooper Flagg", FLAGG, state, "SAS Q3 7:23", Some(41.0)) },
                    { "slot": "UT", "group": "active", "edge": "opp",
                      "you": null,
                      "opp": man("Cade Cunningham", CADE, "final", "@BOS final", Some(36.0)) },
                    { "slot": "BE", "group": "bench", "you": castle, "opp": null },
                    { "slot": "IR", "group": "ir", "you": null, "opp": null },
                ],
                "asToday": { "you": false, "opp": day == 2 },
            },
        })
    }

    /// A play by someone (his NBA id) at a second of the night.
    fn play(id: i64, team: &str, who: (i64, &str), kind: &str, points: i64, at: i64) -> Value {
        json!({
            "play_id": id, "position": id * 10, "period": 3, "clock": "PT07M23.00S",
            "happened_at": format!("2026-12-23T02:{:02}:{:02}Z", at / 60, at % 60),
            "kind": kind, "team": team, "player_id": who.0, "player": who.1,
            "words": format!("does {id}"), "points": points, "away_score": 78, "home_score": 71,
            "players": [who.0],
        })
    }

    const W: (i64, &str) = (WEMBY, "V. Wembanyama");
    const F: (i64, &str) = (FLAGG, "C. Flagg");
    const C: (i64, &str) = (CADE, "C. Cunningham");

    fn sas_dal(rev: i64) -> Value {
        json!({ "game_id": SAS_DAL, "rev": rev, "final": false, "plays": [
            play(1, "SAS", W, "2pt", 2, 10),
            play(2, "DAL", F, "3pt", 3, 40),
            // The league's clock is a few seconds off its own order.
            play(3, "SAS", W, "rebound", 0, 38),
            play(4, "SAS", (99, "D. Vassell"), "steal", 0, 50),
        ]})
    }

    fn det_bos() -> Value {
        json!({ "game_id": DET_BOS, "rev": 9, "final": true, "plays": [
            play(1, "DET", C, "2pt", 2, 25),
            play(2, "DET", C, "block", 0, 60),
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

    fn open(day: Option<usize>, demo: bool) -> MatchupView {
        MatchupView::new(Opened {
            team: 7,
            week: Rc::new(serde_json::from_value(week()).unwrap()),
            tonight: serde_json::from_value(tonight()).unwrap(),
            day,
            demo,
            look: look(),
        })
    }

    /// What was asked for since, in short: "matchup 1", "plays 0022600400".
    fn asked(v: &mut MatchupView) -> Vec<String> {
        let said = |c: Call| match c.kind {
            "terminal" => format!("matchup {}", c.args["query"]["day"]),
            "games" => format!("games {}", c.args["date"]),
            "game_plays" => format!("plays {}", c.args["gameId"].as_str().unwrap()),
            "game_detail" => format!("lines {}", c.args["gameId"].as_str().unwrap()),
            "sleep" => format!("sleep {}", c.args["ms"]),
            "mode" => format!("title {}", c.args["view"].as_str().unwrap()),
            kind => format!("{kind} {}", c.args),
        };
        v.calls().into_iter().map(said).collect()
    }

    fn read(v: &mut MatchupView, day: usize, n: u64, data: Value) {
        v.event(&json!({ "event": "_matchup", "day": day, "n": n, "data": data }));
    }

    fn log(v: &mut MatchupView, day: usize, game: &str, data: Value) {
        v.event(&json!({ "event": "_log", "day": day, "game": game, "data": data }));
    }

    fn push(v: &mut MatchupView, event: &str, data: Value) {
        v.event(&json!({ "event": event, "data": data }));
    }

    fn sheet(who: i64, pts: i64) -> Value {
        json!({ "game_date": "2026-12-22", "games": [], "lines": [{
            "player_id": who, "player_name": "", "game_id": SAS_DAL,
            "min": 28, "pts": pts, "reb": 11, "ast": 3, "blk": 4,
        }]})
    }

    /// Today's, read, with its stream up.
    fn live() -> MatchupView {
        let mut v = open(None, false);
        asked(&mut v);
        read(&mut v, 1, 1, matchup(1, 52.0));
        log(&mut v, 1, SAS_DAL, sas_dal(40));
        log(&mut v, 1, DET_BOS, det_bos());
        push(&mut v, "_up", Value::Null);
        // What was pushed while it came up nothing says, unless the game is over.
        assert_eq!(asked(&mut v), [format!("plays {SAS_DAL}")]);
        log(&mut v, 1, SAS_DAL, sas_dal(40));
        assert_eq!(asked(&mut v), [""; 0]);
        v
    }

    /// The plays listed, newest first, by whose they are and their id.
    fn told(v: &MatchupView) -> Vec<String> {
        let one = |i: &Item| {
            let p = i.first().unwrap();
            format!("{} {}", p.team.as_deref().unwrap(), p.play_id)
        };
        v.items().iter().map(one).collect()
    }

    #[test]
    fn opens_on_today_and_reads_only_the_games_it_is_about() {
        let mut v = open(None, false);
        assert_eq!(v.title(), "Paint Beasts v Lvl. 9 Ogres");
        // Every game is followed: any of them opens over the matchup.
        assert_eq!(v.follows().unwrap(), [SAS_DAL, DET_BOS, CHI_MIA]);
        assert_eq!(
            asked(&mut v),
            [
                "matchup 1".to_string(),
                format!("plays {SAS_DAL}"),
                format!("plays {DET_BOS}"),
            ]
        );
        assert!(screen(&v, 120, 40).contains("reading the lineups…"));
    }

    #[test]
    fn shows_both_lineups_the_plays_and_the_week() {
        let v = live();
        let s = screen(&v, 180, 46);
        for text in [
            "▸Tue 12/22●",
            " Paint Beasts    400.5   projected 1,412.5   21 left to play",
            "62% to win",
            "week 10 · Dec 21 – 27",
            "Tue 12/22 · You 52.0 of 101.5 · 1 on",
            "Them 77.0 of 95.0 · 1 on · 2 to play",
            "▸Victor Wembanyama ",
            "@DAL Q3 7:23  28  24  11   3   0   4  0   0   0/0   0/0  52.0◂ C     41.0",
            "Cooper Flagg",
            "Stephon Castle ques",
            "1 game on",
            " Q3  7:23 DAL C. Flagg does 2",
            "SAS 78 DAL 71 │",
            "DET 78 BOS 71 │",
            " Mon 12/21     210.5   180.0    +30.5",
            "▸Tue 12/22      52.0    77.0    −25.0",
            " Wed 12/23     120.0   140.0    −20.0",
            " so far        400.5   398.0     +2.5",
            " projected   1,412.5 1,380.0    +32.5",
            "● live",
        ] {
            assert!(s.contains(text), "{text}\n{s}");
        }
        // Nobody of theirs is in the UT spot across from Cunningham, and an empty IR is not said.
        assert!(s.contains("(open)") && !s.contains(" IR "), "{s}");
    }

    #[test]
    fn a_narrow_screen_has_what_fits_and_the_rest_a_key_away() {
        let mut v = live();
        let s = screen(&v, 54, 46);
        for text in [
            "▸V. Wembanyama     52.0◂ C     41.0 C. Flagg",
            "Tue · You 52.0 of 101.5",
            "Victor Wembanyama · @DAL Q3 7:23 · 24 pts, 11 reb,",
            "╭ Plays",
            "· SAS 78 DAL 71",
            "╭ Week",
        ] {
            assert!(s.contains(text), "{text}\n{s}");
        }
        let s = screen(&v, 54, 11);
        assert!(s.contains(" Lineups │ Plays │ Week "), "{s}");
        assert!(s.contains("62% to win") && !s.contains("╭ Plays"), "{s}");
        keys(&mut v, "\t");
        assert!(screen(&v, 54, 11).contains("╭ Plays"));
        keys(&mut v, "\t");
        assert!(screen(&v, 54, 11).contains("so far"));
        // The last name alone, on the narrowest.
        keys(&mut v, "\t");
        assert!(screen(&v, MIN_COLS, MIN_ROWS).contains("▸Wembanyama"));
    }

    #[test]
    fn a_push_changes_his_line_at_once_and_has_the_points_read() {
        let mut v = live();
        // Somebody else's line is nothing here.
        push(&mut v, "lines", sheet(99, 30));
        assert_eq!(asked(&mut v), [""; 0]);
        push(&mut v, "lines", sheet(WEMBY, 27));
        assert!(screen(&v, 180, 46).contains("@DAL Q3 7:23  28  27  11"));
        assert_eq!(v.day().lit, HashSet::from([(WEMBY, Col::Pts)]));
        assert_eq!(asked(&mut v), ["matchup 1"]);
        // One read at a time: what is pushed meanwhile is read after it.
        push(&mut v, "lines", sheet(WEMBY, 29));
        assert_eq!(asked(&mut v), [""; 0]);
        read(&mut v, 1, 2, matchup(1, 55.0));
        assert_eq!(asked(&mut v), ["matchup 1"]);
        read(&mut v, 1, 3, matchup(1, 57.0));
        assert_eq!(asked(&mut v), [""; 0]);
        let s = screen(&v, 180, 46);
        assert!(s.contains("● V. Wembanyama +2.0"), "{s}");
        assert!(s.contains("405.5"), "{s}");
        // A game's end settles it, whoever is in the push.
        let over = json!({ "game_date": "2026-12-22", "lines": [], "games": [{
            "game_id": SAS_DAL, "period": 4, "game_clock": "", "away_score": 101,
            "home_score": 99, "game_status": 3,
        }]});
        push(&mut v, "final", over);
        assert_eq!(asked(&mut v), ["matchup 1"]);
        // Another night's sheet is not this one's.
        let mut other = sheet(WEMBY, 2);
        other["game_date"] = json!("2026-12-23");
        push(&mut v, "lines", other);
        assert!(screen(&v, 180, 46).contains("  29  11"));
    }

    #[test]
    fn what_the_stream_opens_with_is_no_change() {
        let mut v = live();
        push(&mut v, "snapshot", sheet(WEMBY, 27));
        assert!(v.day().lit.is_empty());
        assert_eq!(asked(&mut v), [""; 0]);
        assert!(screen(&v, 180, 46).contains("  27  11"));
    }

    #[test]
    fn an_older_answer_never_takes_the_score_back() {
        let mut v = live();
        read(&mut v, 1, 5, matchup(1, 60.0));
        read(&mut v, 0, 4, matchup(0, 12.0));
        assert!(screen(&v, 120, 40).contains("408.5"));
        assert_eq!(v.last().unwrap().you.now, Some(408.5));
    }

    #[test]
    fn plays_of_all_the_games_read_as_one_story() {
        let mut v = live();
        // By when they happened, a game's own in the league's order; Vassell is nobody's.
        assert_eq!(told(&v), ["DET 2", "SAS 3", "DAL 2", "DET 1", "SAS 1"]);
        let mut kinds = |k: &str| {
            keys(&mut v, k);
            told(&v)
        };
        assert_eq!(kinds("1"), ["DAL 2", "DET 1", "SAS 1"]);
        assert_eq!(kinds("16"), ["DET 2"]);
        assert_eq!(kinds("0t"), ["DET 2", "SAS 3", "DAL 2", "DET 1", "SAS 1"]);
        assert_eq!(kinds("t"), ["SAS 3", "SAS 1"]);
        assert_eq!(kinds("t"), ["DET 2", "DAL 2", "DET 1"]);
        keys(&mut v, "8");
        let s = screen(&v, 120, 40);
        assert!(s.contains("Plays · fouls · their players"), "{s}");
        assert!(s.contains("no fouls by their players"), "{s}");
    }

    #[test]
    fn the_plays_of_all_the_games_are_searched() {
        let mut v = live();
        let all = told(&v);
        keys(&mut v, "/victor");
        assert_eq!((v.focus, v.typing()), (Pane::Plays, true));
        assert_eq!(told(&v), ["SAS 3", "SAS 1"]);
        let s = screen(&v, 180, 46);
        assert!(s.contains("Plays · \"victor\""), "{s}");
        assert!(s.contains("2 of 5 plays"), "{s}");
        keys(&mut v, " dunk\r");
        let s = screen(&v, 180, 46);
        let none = "no plays by your players or theirs with \"victor dunk\"";
        assert!(s.contains(none), "{s}");
        // Another day keeps it; esc lets it go.
        keys(&mut v, "]\x1b[");
        assert_eq!(told(&v), all);
        // It is typed in the game over the matchup too, and that one's is its own.
        keys(&mut v, "o/q");
        assert!(v.typing());
        assert!(!v.typed.open);
    }

    #[test]
    fn a_name_the_box_scores_bring_is_found_as_they_come() {
        let mut v = live();
        let mut fed = play(5, "SAS", W, "2pt", 2, 70);
        fed["note"] = json!("D. Vassell assist");
        fed["players"] = json!([WEMBY, 99]);
        let next =
            json!({ "game_id": SAS_DAL, "rev": 41, "final": false, "plays": [fed], "gone": [] });
        push(&mut v, "plays", next);
        // Someone on neither lineup: his whole name is only in the box score.
        keys(&mut v, "/devin");
        assert_eq!(told(&v), [""; 0]);
        let lines = json!({ "game": game(SAS_DAL, "SAS", "DAL", "in_progress"), "lines": [
            { "player_id": 99, "player_name": "Devin Vassell", "team": "SAS", "pts": 6 },
        ]});
        v.event(&json!({ "event": "_lines", "day": 1, "game": SAS_DAL, "data": lines }));
        assert_eq!(told(&v), ["SAS 5"]);
    }

    #[test]
    fn a_players_plays_from_his_spot() {
        let mut v = live();
        keys(&mut v, "→↓p");
        assert_eq!(told(&v), ["DET 2", "DET 1"]);
        assert!(screen(&v, 120, 40).contains("Plays · C. Cunningham"));
        // And from a play, whose it is; the same key brings everyone back.
        keys(&mut v, "\tp");
        assert_eq!(told(&v).len(), 5);
        keys(&mut v, "↓p");
        assert_eq!(told(&v), ["SAS 3", "SAS 1"]);
    }

    #[test]
    fn pushed_plays_come_in_and_a_gap_reads_the_game_again() {
        let mut v = live();
        let next = |rev: i64, p: Value| json!({ "game_id": SAS_DAL, "rev": rev, "final": false, "plays": [p], "gone": [] });
        push(&mut v, "plays", next(41, play(5, "SAS", W, "3pt", 3, 70)));
        assert_eq!(told(&v)[0], "SAS 5");
        assert_eq!(asked(&mut v), [""; 0]);
        push(&mut v, "plays", next(43, play(7, "DAL", F, "2pt", 2, 90)));
        assert_eq!(told(&v)[0], "SAS 5");
        assert_eq!(asked(&mut v), [format!("plays {SAS_DAL}")]);
        log(&mut v, 1, SAS_DAL, sas_dal(42));
        assert_eq!(told(&v)[0], "DAL 7");
    }

    #[test]
    fn the_plays_hold_their_place_while_more_come() {
        let mut v = live();
        let many: Vec<Value> = (1..40).map(|i| play(i, "SAS", W, "2pt", 2, i)).collect();
        let all = json!({ "game_id": SAS_DAL, "rev": 50, "final": false, "plays": many });
        v.days[1].games[0].log.held = serde_json::from_value(all).unwrap();
        v.relist();
        keys(&mut v, "\tdd");
        let before = screen(&v, 54, 14);
        assert!(before.contains("newer"), "{before}");
        let line = |s: &str| s.lines().nth(4).unwrap().to_string();
        let change = json!({
            "game_id": SAS_DAL, "rev": 51, "final": false, "gone": [],
            "plays": [play(60, "SAS", W, "2pt", 2, 90)],
        });
        push(&mut v, "plays", change);
        assert_eq!(line(&screen(&v, 54, 14)), line(&before));
        keys(&mut v, "g");
        assert!(screen(&v, 54, 14).contains("does 60"));
    }

    #[test]
    fn another_day_is_read_when_it_is_turned_to() {
        let mut v = live();
        keys(&mut v, "[");
        // Its plays wait for its spots, which say whose they are.
        assert_eq!(asked(&mut v), ["matchup 0", "games \"2026-12-21\""]);
        let mut night = json!({ "date": "2026-12-21", "games": [
            game("0022600390", "SAS", "HOU", "final"), game("0022600391", "CHI", "NYK", "final"),
        ]});
        night["games"][0]["game_date"] = json!("2026-12-21");
        v.event(&json!({ "event": "_games", "day": 0, "data": night }));
        assert_eq!(asked(&mut v), [""; 0]);
        read(&mut v, 0, 2, matchup(0, 48.5));
        assert_eq!(asked(&mut v), ["plays 0022600390", "lines 0022600390"]);
        let lines = json!({ "game": night["games"][0], "lines": [{
            "player_id": WEMBY, "player_name": "Victor Wembanyama", "team": "SAS",
            "pts": 33, "reb": 14, "fpts": 60,
        }]});
        v.event(&json!({ "event": "_lines", "day": 0, "game": "0022600390", "data": lines }));
        let s = screen(&v, 180, 46);
        assert!(s.contains("Mon 12/21 · You 48.5"), "{s}");
        assert!(s.contains("@HOU final     0  33  14"), "{s}");
        // A day to come has no plays to read, and says whose spots it borrows.
        keys(&mut v, "]]");
        assert_eq!(asked(&mut v), ["matchup 2", "games \"2026-12-23\""]);
        read(&mut v, 2, 3, matchup(2, 47.0));
        assert_eq!(asked(&mut v), [""; 0]);
        let s = screen(&v, 180, 46);
        assert!(s.contains("Wed 12/23 · You 101.5 projected"), "{s}");
        assert!(
            s.contains("their lineup is today's: a later day's isn't set yet"),
            "{s}"
        );
        // Read once: back to a day held asks for nothing, and the days end where the week does.
        keys(&mut v, "[[[");
        assert_eq!(v.at, 0);
        assert_eq!(asked(&mut v), [""; 0]);
    }

    #[test]
    fn what_is_pushed_behind_another_day_is_read_on_the_way_back() {
        let mut v = live();
        keys(&mut v, "[");
        asked(&mut v);
        read(&mut v, 0, 2, matchup(0, 48.5));
        push(&mut v, "lines", sheet(WEMBY, 27));
        // The score over the day on screen moved.
        assert_eq!(asked(&mut v), ["matchup 0"]);
        let gap = json!({ "game_id": SAS_DAL, "rev": 45, "final": false, "plays": [], "gone": [] });
        push(&mut v, "plays", gap);
        assert_eq!(asked(&mut v), [""; 0]);
        keys(&mut v, "]");
        assert_eq!(
            asked(&mut v),
            ["matchup 1".to_string(), format!("plays {SAS_DAL}")]
        );
    }

    #[test]
    fn someone_since_dropped_is_known_by_who_he_played() {
        let mut v = open(Some(0), false);
        assert_eq!(asked(&mut v), ["matchup 0", "games \"2026-12-21\""]);
        let mut then = matchup(0, 48.5);
        for r in then["day"]["rows"].as_array_mut().unwrap() {
            r["you"] = json!(null);
            r["opp"] = json!(null);
        }
        then["day"]["rows"][0]["you"] = man("Kon Knueppel", 5, "final", "@NYK final", Some(20.0));
        read(&mut v, 0, 1, then);
        let night = json!({ "date": "2026-12-21", "games": [
            game("0022600390", "SAS", "HOU", "final"), game("0022600391", "CHI", "NYK", "final"),
        ]});
        v.event(&json!({ "event": "_games", "day": 0, "data": night }));
        assert_eq!(asked(&mut v), ["plays 0022600391", "lines 0022600391"]);
    }

    #[test]
    fn one_traded_since_is_known_by_who_he_played() {
        let mut v = open(Some(0), false);
        asked(&mut v);
        // Cunningham's team is Detroit's now; that Monday he played Houston for New York.
        let mut night = tonight();
        night["games"] = json!([
            game("0022600390", "NYK", "HOU", "final"),
            game("0022600391", "DET", "MIA", "final"),
        ]);
        v.event(&json!({ "event": "_games", "day": 0, "data": night }));
        let mut day = matchup(0, 48.5);
        day["day"]["rows"][0]["you"] = Value::Null;
        day["day"]["rows"][0]["opp"] = Value::Null;
        day["day"]["rows"][2]["you"] = Value::Null;
        day["day"]["rows"][1]["opp"] = man("Cade Cunningham", CADE, "final", "@HOU final", None);
        read(&mut v, 0, 1, day);
        assert_eq!(asked(&mut v), ["plays 0022600390", "lines 0022600390"]);
        keys(&mut v, "jlo");
        assert!(matches!(&v.over, Some(Over::Game(g)) if g.game().home_team == "HOU"));
    }

    #[test]
    fn a_push_is_newer_than_a_read_asked_for_before_it() {
        let mut v = live();
        push(&mut v, "_lost", Value::Null);
        push(&mut v, "_beat", Value::Null);
        assert!(asked(&mut v).contains(&format!("lines {SAS_DAL}")));
        // The stream is back, and says more than the read that was on its way.
        push(&mut v, "_up", Value::Null);
        push(&mut v, "lines", sheet(WEMBY, 27));
        let line = |id: i64, pts: i64| json!({ "player_id": id, "game_id": SAS_DAL, "pts": pts });
        let read = |source: &str| {
            json!({ "event": "_lines", "day": 1, "game": SAS_DAL, "data": {
                "lines_source": source, "lines": [line(WEMBY, 24), line(FLAGG, 19)],
            }})
        };
        v.event(&read("live"));
        let pts = |v: &MatchupView, id: i64| v.day().lines[&id].pts;
        assert_eq!((pts(&v, WEMBY), pts(&v, FLAGG)), (27.0, 19.0));
        // What the game was settled at is the last word.
        v.event(&read("settled"));
        assert_eq!(pts(&v, WEMBY), 24.0);
    }

    #[test]
    fn the_picker_can_take_all_the_room() {
        let mut v = live();
        log(&mut v, 1, SAS_DAL, sas_dal(41));
        keys(&mut v, "\tf");
        for key in ["", "G", "k", "g", "j", "G"] {
            keys(&mut v, key);
            for h in MIN_ROWS..24 {
                screen(&v, MIN_COLS, h);
            }
        }
    }

    #[test]
    fn without_the_stream_it_reads_on_a_timer() {
        let mut v = live();
        push(&mut v, "_ended", Value::Null);
        assert!(screen(&v, 120, 40).contains("read every 30 s"));
        let wants = |v: &mut MatchupView| {
            let mut all = asked(v);
            all.sort();
            all
        };
        let all = [
            "games null".to_string(),
            format!("lines {SAS_DAL}"),
            format!("lines {DET_BOS}"),
            format!("plays {SAS_DAL}"),
            "sleep 30000".to_string(),
        ];
        assert_eq!(wants(&mut v), all);
        v.event(&json!({ "event": "_games", "day": 1, "data": tonight() }));
        log(&mut v, 1, SAS_DAL, sas_dal(41));
        v.event(&json!({ "event": "_lines", "day": 1, "game": SAS_DAL, "data": { "lines": [] } }));
        v.event(&json!({ "event": "_lines", "day": 1, "game": DET_BOS, "data": { "lines": [] } }));
        assert_eq!(asked(&mut v), [""; 0]);
        push(&mut v, "_beat", Value::Null);
        let again = wants(&mut v);
        assert!(again.contains(&format!("plays {SAS_DAL}")), "{again:?}");
        assert!(again.contains(&"sleep 30000".to_string()), "{again:?}");
        assert!(!again.contains(&format!("plays {DET_BOS}")), "{again:?}");
    }

    #[test]
    fn a_read_that_fails_is_tried_again_and_said() {
        let mut v = open(None, false);
        asked(&mut v);
        let fail = |v: &mut MatchupView| {
            v.event(&json!({ "event": "_matchup", "day": 1, "n": 1, "message": "ESPN timed out" }))
        };
        fail(&mut v);
        assert_eq!(asked(&mut v), ["sleep 4000"]);
        let s = screen(&v, 120, 40);
        assert!(
            s.contains("couldn't read the lineups: ESPN timed out"),
            "{s}"
        );
        v.event(&json!({ "event": "_retry", "what": "matchup", "day": 1 }));
        assert_eq!(asked(&mut v), ["matchup 1"]);
        fail(&mut v);
        assert_eq!(asked(&mut v), ["sleep 8000"]);
        // An answer that isn't one is a failure too, not an empty matchup.
        v.event(&json!({ "event": "_retry", "what": "matchup", "day": 1 }));
        asked(&mut v);
        read(&mut v, 1, 3, json!("soon"));
        assert!(screen(&v, 120, 40).contains("the answer didn't read"));
        v.event(&json!({ "event": "_log", "day": 1, "game": SAS_DAL, "message": "no answer" }));
        assert_eq!(asked(&mut v), ["sleep 16000", "sleep 4000"]);
        assert!(screen(&v, 120, 40).contains("couldn't read the plays: no answer"));
    }

    #[test]
    fn a_season_and_a_game_open_over_it() {
        let mut v = live();
        keys(&mut v, "\r");
        assert_eq!(asked(&mut v), [format!("stats {{\"nbaId\":{WEMBY}}}")]);
        assert!(screen(&v, 120, 40).contains("reading V. Wembanyama…"));
        v.event(&json!({ "event": "_season", "id": WEMBY, "data": null }));
        assert!(screen(&v, 120, 40).contains("no stats stored for Victor Wembanyama"));
        // His game, with the stream the matchup holds.
        keys(&mut v, "o");
        assert_eq!(
            asked(&mut v),
            [
                "title SAS at DAL".to_string(),
                format!("lines {SAS_DAL}"),
                format!("plays {SAS_DAL}"),
            ]
        );
        assert!(screen(&v, 120, 40).contains("SAS 78 Spurs"));
        // What is pushed is held under it all the while.
        push(&mut v, "lines", sheet(WEMBY, 31));
        assert_eq!(asked(&mut v), ["matchup 1"]);
        keys(&mut v, "q");
        assert_eq!(asked(&mut v), ["title Paint Beasts v Lvl. 9 Ogres"]);
        assert!(screen(&v, 180, 46).contains("  31  11"));
        assert_eq!(v.key(Key::Char('q')), Flow::Quit);
    }

    #[test]
    fn a_plays_own_game_opens_too() {
        let mut v = live();
        keys(&mut v, "\to");
        assert_eq!(asked(&mut v)[0], "title DET at BOS");
        keys(&mut v, "\x1b[");
        asked(&mut v);
        // A day whose games aren't read says so.
        keys(&mut v, "\t\t");
        read(&mut v, 0, 2, matchup(0, 48.5));
        keys(&mut v, "o");
        assert!(screen(&v, 120, 40).contains("the night's games aren't read yet"));
    }

    #[test]
    fn a_category_league_shows_its_categories() {
        let mut v = live();
        let mut read_ = matchup(1, 52.0);
        read_["record"] = json!({ "won": 5, "lost": 3, "tied": 1 });
        read_["you"]["now"] = json!(null);
        read_["you"]["projected"] = json!(null);
        read_["categories"] = json!([
            { "label": "FG%", "you": 0.481, "opp": 0.455, "isRate": true, "leader": "you" },
            { "label": "TO", "you": 31, "opp": 28, "lowerIsBetter": true, "leader": "opp" },
        ]);
        read(&mut v, 1, 2, read_);
        let s = screen(&v, 120, 40);
        for text in [
            " Paint Beasts        5   21 left to play",
            "1 tied · week 10",
            "╭ Categories",
            " FG%       .481    .455  you",
            " TO          31      28  them · fewer",
        ] {
            assert!(s.contains(text), "{text}\n{s}");
        }
        assert!(screen(&v, 54, 11).contains(" Lineups │ Plays │ Categories "));
    }

    #[test]
    fn the_samples_days_are_its_own() {
        let mut v = open(None, true);
        asked(&mut v);
        read(&mut v, 1, 1, matchup(1, 52.0));
        push(&mut v, "_up", Value::Null);
        asked(&mut v);
        // Tonight's real lines say nothing of a made-up night.
        push(&mut v, "lines", sheet(WEMBY, 2));
        assert_eq!(asked(&mut v), [""; 0]);
        let s = screen(&v, 180, 46);
        assert!(s.contains("@DAL Q3 7:23  28  24  11"), "{s}");
        assert!(s.contains("Plays · tonight's real games"), "{s}");
        // Nor has it any other night's plays.
        keys(&mut v, "[");
        assert_eq!(asked(&mut v), ["matchup 0"]);
        read(&mut v, 0, 2, matchup(0, 48.5));
        assert_eq!(asked(&mut v), [""; 0]);
        assert!(screen(&v, 180, 46).contains("have plays only today"));
    }

    #[test]
    fn a_night_that_is_over_is_not_followed() {
        let mut night = tonight();
        for g in night["games"].as_array_mut().unwrap() {
            g["status"] = json!("final");
        }
        let mut v = MatchupView::new(Opened {
            team: 7,
            week: Rc::new(serde_json::from_value(week()).unwrap()),
            tonight: serde_json::from_value(night).unwrap(),
            day: None,
            demo: false,
            look: look(),
        });
        assert_eq!(v.follows(), None);
        // Nothing will push its lines, so they are read.
        assert!(asked(&mut v).contains(&format!("lines {SAS_DAL}")));
        assert!(!screen(&v, 120, 40).contains("connecting"));
    }

    #[test]
    fn draws_in_any_size() {
        let mut views = vec![open(None, false), open(Some(2), false), live(), live()];
        keys(&mut views[3], "\tf\t\t→");
        for v in &mut views {
            for (w, h) in [
                (1, 1),
                (MIN_COLS, MIN_ROWS),
                (54, 11),
                (54, 46),
                (80, 24),
                (99, 30),
                (100, 17),
                (110, 40),
                (171, 12),
                (172, 60),
                (199, 11),
                (230, 11),
                (300, 90),
            ] {
                for _ in 0..PANES.len() {
                    let s = screen(v, w, h);
                    if w >= MIN_COLS {
                        assert!(s.contains("q close"), "{w}x{h}\n{s}");
                    }
                    keys(v, "\t");
                }
            }
        }
    }
}
