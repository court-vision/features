//! The week's players and days, worked out from the facts: who is on each roster each day, each
//! player's game each day (a box score, tonight's live line, or the schedule), and our verdicts laid
//! over the games left. Ported from the Week desk's `lib/week-source.ts` (`sourceFromApi`) and
//! `lib/availability.ts` (`withVerdicts`).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::NaiveDate;
use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use sport::{Night, Sport, KINDS};

use super::board::{LineupPlayer, LineupState};
use super::facts::{
    DailyMatchup, DailyTeam, DayEntry, Facts, Matchup, MatchupLimit, MatchupMinimum, MatchupPlayer, Verdict,
    WeeklyMatchup,
};
use super::worth::Holds;
use crate::categories::Base;
use crate::limits::{Limit, Minimum};
use crate::valuation::Category;

/// Whether a day is over, today, or still to come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DayKind {
    Past,
    Today,
    Future,
}

/// One day of the week.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WeekDay {
    pub index: usize,
    /// YYYY-MM-DD
    pub date: String,
    /// "Tue"
    pub dow: String,
    pub kind: DayKind,
}

impl WeekDay {
    /// The day it is, as a date.
    pub fn on(&self) -> Option<NaiveDate> {
        self.date.parse().ok()
    }

    /// Whether a game on `date` (YYYY-MM-DD) is played by this day's lineup: on the day itself or, where
    /// a lineup covers a week, on any day of that week.
    pub fn covers(&self, date: &str, sport: Sport) -> bool {
        let same_period = |(day, on)| sport.periods_between(day, on) == 0;
        self.date == date || self.on().zip(date.parse().ok()).is_some_and(same_period)
    }
}

/// Where a game stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum GameStatus {
    Scheduled,
    Live,
    Final,
}

/// One game's box score (final or so far). The columns are basketball's: in any other sport they are 0
/// and the score is in `stats`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "BoxScore")]
pub struct StatLine {
    pub min: Option<f64>,
    pub pts: f64,
    pub reb: f64,
    pub ast: f64,
    pub stl: f64,
    pub blk: f64,
    pub tov: f64,
    pub fgm: f64,
    pub fga: f64,
    pub ftm: f64,
    pub fta: f64,
    pub fg3m: f64,
    /// By the sport's stat keys: "pass_yds", "rush_td". Basketball's has only what a category league scores that
    /// has no column: the threes tried ("fg3a") behind its 3P%.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stats: BTreeMap<String, f64>,
}

/// Whether a sport's box scores are `StatLine`'s columns, not its `stats`.
pub(crate) fn in_columns(sport: Sport) -> bool {
    sport == Sport::Nba
}

impl StatLine {
    /// Nothing recorded.
    pub const NONE: StatLine = StatLine {
        min: Some(0.0),
        pts: 0.0,
        reb: 0.0,
        ast: 0.0,
        stl: 0.0,
        blk: 0.0,
        tov: 0.0,
        fgm: 0.0,
        fga: 0.0,
        ftm: 0.0,
        fta: 0.0,
        fg3m: 0.0,
        stats: BTreeMap::new(),
    };

    /// Adds a share of another line to this one.
    pub fn add(&mut self, more: &StatLine, share: f64) {
        self.min = Some(self.min.unwrap_or(0.0) + more.min.unwrap_or(0.0) * share);
        for (sum, x) in [
            (&mut self.pts, more.pts),
            (&mut self.reb, more.reb),
            (&mut self.ast, more.ast),
            (&mut self.stl, more.stl),
            (&mut self.blk, more.blk),
            (&mut self.tov, more.tov),
            (&mut self.fgm, more.fgm),
            (&mut self.fga, more.fga),
            (&mut self.ftm, more.ftm),
            (&mut self.fta, more.fta),
            (&mut self.fg3m, more.fg3m),
        ] {
            *sum += x * share;
        }
        for (key, x) in &more.stats {
            *self.stats.entry(key.clone()).or_insert(0.0) += x * share;
        }
    }

    /// To two decimals: sums of many shares have a long tail.
    pub fn rounded(mut self) -> StatLine {
        let round = |x: f64| crate::round(x, 2);
        self.min = self.min.map(round);
        for x in [
            &mut self.pts,
            &mut self.reb,
            &mut self.ast,
            &mut self.stl,
            &mut self.blk,
            &mut self.tov,
            &mut self.fgm,
            &mut self.fga,
            &mut self.ftm,
            &mut self.fta,
            &mut self.fg3m,
        ] {
            *x = round(*x);
        }
        self.stats.values_mut().for_each(|x| *x = round(*x));
        self
    }

    /// One stat off it, a rate worked out from its makes and attempts; none for a key it doesn't have. One that
    /// isn't among basketball's columns is the sport's own.
    pub fn stat(&self, key: &str) -> Option<f64> {
        let rate = |made: f64, tried: f64| if tried > 0.0 { made / tried } else { 0.0 };
        Some(match key {
            "min" => return self.min,
            "pts" => self.pts,
            "reb" => self.reb,
            "ast" => self.ast,
            "stl" => self.stl,
            "blk" => self.blk,
            "tov" | "to" => self.tov,
            "fg3m" | "3pm" => self.fg3m,
            "fgm" => self.fgm,
            "fga" => self.fga,
            "ftm" => self.ftm,
            "fta" => self.fta,
            "fg_pct" => rate(self.fgm, self.fga),
            "ft_pct" => rate(self.ftm, self.fta),
            "fg3_pct" => rate(self.fg3m, *self.stats.get("fg3a")?),
            "ato" => rate(self.ast, self.tov),
            _ => return self.stats.get(key).copied(),
        })
    }
}

/// Our verdict on a player's game, with what decided it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Ruling {
    pub verdict: String,
    pub decided_by: Option<String>,
    pub reason: Option<String>,
    pub expected_return: Option<String>,
    pub changed_at: Option<String>,
}

/// A player's game on one day.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DayGame {
    /// "@ LAL" / "vs HOU", when known.
    pub opp: Option<String>,
    /// "19:30" ET, when known.
    pub time: Option<String>,
    /// YYYY-MM-DD: the date it is on, where a lineup day covers more than one. None: the day's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    pub status: GameStatus,
    /// Final or in-progress fantasy points; None before tip.
    pub fpts: Option<f64>,
    /// In progress: "Q3 4:12".
    pub clock: Option<String>,
    /// In progress: he is on the court, as of the last read of his game. Left out when he isn't.
    #[serde(default, rename = "onCourt", skip_serializing_if = "std::ops::Not::not")]
    pub on_court: bool,
    /// Share of the game still to play: 1 before tip, 0 at the final.
    pub remaining: f64,
    /// Ruled out for this game: our verdict when we hold one, else ESPN's status.
    pub out: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<StatLine>,
    /// A category league, a game that isn't over: what he is expected to record in all of it if he plays
    /// (`week::expected`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<StatLine>,
    /// The same by the kind of player a slot is for (`Slots::player_kind`), once the sport's model was asked and has
    /// that day of his: nothing for a kind is a slot he adds nothing in. Baseball has hitters who pitch, one day in
    /// five. A lineup puts the one for his slot in `expected` (`expected_in`).
    #[serde(skip)]
    pub expected_by: Option<[Option<Likely>; KINDS]>,
    /// What it holds for him by the kind of slot he is in, in a sport where that isn't the same for every game
    /// (`week::worth`). None: his board's price stands for it.
    #[serde(skip)]
    pub holds: Option<Holds>,
    /// The sport's model's word on it in every other sport (`week::worth`). None: it wasn't asked, or doesn't know him.
    #[serde(skip)]
    pub night: Option<Night>,
    /// A game to come: the chance that he plays it, and his points if he does. What a total counts him for is the two
    /// together. Left out when nobody asked the sport's model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chance: Option<f64>,
    #[serde(default, rename = "ifPlays", skip_serializing_if = "Option::is_none")]
    pub if_plays: Option<f64>,
    /// The chance that he starts it, for a pitcher in line to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts: Option<f64>,
    /// His team plays, and he isn't expected to: a starting pitcher between two turns.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rests: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ruling: Option<Ruling>,
}

/// What he is expected to record in a game if he plays it, and the chance that he does.
#[derive(Clone, Debug, PartialEq)]
pub struct Likely {
    pub line: StatLine,
    pub chance: f64,
}

impl DayGame {
    /// Takes what it holds for him, as one on the bench.
    pub fn hold(&mut self, holds: Option<Holds>) {
        self.holds = holds;
        (self.starts, self.rests) = (self.starts_in(None), self.rests_in(None));
        self.say_odds(None);
    }

    /// Takes the sport's model's word on it, where every game of his team's is his.
    pub fn priced(&mut self, night: Option<Night>) {
        self.night = night;
        self.say_odds(None);
    }

    fn say_odds(&mut self, kind: Option<usize>) {
        (self.chance, self.if_plays) = self.odds_in(kind);
    }

    /// The chance that he plays it in a slot for a kind of player, before it has begun, and his points there if he does.
    /// Of two games on one day: that he plays at all, and his points in as many as he is expected to play.
    pub fn odds_in(&self, kind: Option<usize>) -> (Option<f64>, Option<f64>) {
        let to_come = self.status == GameStatus::Scheduled && !self.out;
        let night = self.holds.map_or(self.night, |holds| holds.night(kind)).filter(|_| to_come);
        let round = |x: f64| crate::round(x, 2);
        let points = night.map(|n| round(n.value * n.chance.max(1.0)));
        let chance =
            night.map(|n| n.chance).or_else(|| self.likely(kind).filter(|_| to_come).map(|(_, chance)| chance));
        (chance.map(|chance| round(chance.min(1.0))), points)
    }

    /// His points in all of a game under way that he is in, by the sport's model: he plays it, whatever was said before.
    /// None when he has left it hurt.
    fn in_it(&self) -> Option<f64> {
        let hurt = self.out || self.ruling.as_ref().is_some_and(|r| r.verdict == "out");
        let on = self.status == GameStatus::Live && self.appeared() && !hurt;
        self.night.filter(|_| on).map(|n| n.value * n.chance.max(1.0))
    }

    /// What he is expected to add in a slot for a kind of player (none: on the bench, where he is worth the most). None
    /// when it is his board's price that says so.
    pub fn worth_in(&self, kind: Option<usize>) -> Option<f64> {
        self.holds.map(|holds| holds.night(kind).map_or(0.0, |night| night.expected()))
    }

    /// Whether he isn't expected to play in a slot for a kind of player.
    pub fn rests_in(&self, kind: Option<usize>) -> bool {
        self.holds.is_some_and(|holds| holds.rests(kind))
    }

    /// The chance that he starts the game in a slot for a kind of player, before it has begun.
    pub fn starts_in(&self, kind: Option<usize>) -> Option<f64> {
        self.holds
            .filter(|_| self.status == GameStatus::Scheduled)?
            .start(kind)
            .map(|part| crate::round(part.chance, 2))
    }

    /// The same game as one in a slot for a kind of player has it.
    pub fn in_slot(&self, kind: Option<usize>) -> DayGame {
        let expected = self.expected_in(kind).cloned();
        let mut out = DayGame { expected, starts: self.starts_in(kind), rests: self.rests_in(kind), ..self.clone() };
        out.say_odds(kind);
        out
    }

    /// He has done something in it.
    pub fn appeared(&self) -> bool {
        self.line.as_ref().is_some_and(|line| !line.stats.is_empty() || line.min.is_some_and(|min| min > 0.0))
    }

    /// What he is expected to record in a starting slot for a kind of player if he plays, and nothing else he does that
    /// day. With no kind, as on the bench: as what he is worth the most, which is how his odds go (`odds_in`).
    pub fn expected_in(&self, kind: Option<usize>) -> Option<&StatLine> {
        self.likely(kind).map(|(line, _)| line)
    }

    /// The same with the chance that he plays, which is what a total counts it at.
    pub fn likely(&self, kind: Option<usize>) -> Option<(&StatLine, f64)> {
        let best = || self.holds.and_then(|holds| holds.best());
        match (&self.expected_by, kind) {
            (Some(by), Some(kind)) => by[kind].as_ref(),
            (Some(by), None) => best().and_then(|kind| by[kind].as_ref()).or_else(|| by.iter().flatten().next()),
            // what came with the request is all there is to go by
            (None, _) => return self.expected.as_ref().map(|line| (line, self.chance.unwrap_or(1.0))),
        }
        .map(|likely| (&likely.line, likely.chance))
    }

    /// Nothing was recorded of him: once the day is over, he didn't play in it.
    pub fn no_line(&self) -> bool {
        self.fpts.is_none() && self.line.is_none()
    }

    /// A game to come: whom it is against, its tip and its own date, when known.
    pub fn scheduled(opp: Option<String>, time: Option<String>, date: Option<String>, out: bool) -> Self {
        DayGame {
            opp,
            time,
            date,
            status: GameStatus::Scheduled,
            fpts: None,
            clock: None,
            on_court: false,
            remaining: 1.0,
            out,
            line: None,
            expected: None,
            expected_by: None,
            holds: None,
            night: None,
            chance: None,
            if_plays: None,
            starts: None,
            rests: false,
            ruling: None,
        }
    }
}

/// One player over the week.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SourcePlayer {
    /// The provider's id (ESPN's).
    pub id: i64,
    pub name: String,
    pub team: String,
    pub nba_id: Option<i64>,
    /// Projected points per game.
    pub avg: f64,
    /// His price on each day index where the engine has one (off that day's board); a day
    /// without one reads `avg`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_avg: Option<Vec<Option<f64>>>,
    /// His rest-of-season price, when priced.
    #[serde(default)]
    pub season: Option<f64>,
    pub injury: Option<String>,
    /// Active slot ids he may fill (used when there is no board).
    pub eligible: Vec<i64>,
    /// One entry per day index; None = no game.
    pub games: Vec<Option<DayGame>>,
}

/// A player's projected points on a day, at his chance to play: what the day holds for him, else that day's own price
/// where he has one, else his per-game figure.
pub fn avg_on(p: &SourcePlayer, day: usize) -> f64 {
    worth_on(p, day, None)
}

/// The same in a slot for a kind of player (none: the bench).
pub fn worth_on(p: &SourcePlayer, day: usize, kind: Option<usize>) -> f64 {
    let game = p.games.get(day).and_then(Option::as_ref);
    let held = game.and_then(|g| g.worth_in(kind).or_else(|| g.in_it()));
    held.or_else(|| price_on(p, day)).unwrap_or(p.avg)
}

/// His own price on a day, where the engine has one.
fn price_on(p: &SourcePlayer, day: usize) -> Option<f64> {
    p.day_avg.as_ref().and_then(|d| d.get(day).copied().flatten())
}

/// Whether he is expected to cost his team points on a day, so that an empty spot is worth more. A stored
/// average never says so: it isn't about that day.
pub fn costs_on(p: &SourcePlayer, day: usize) -> bool {
    let held = p.games.get(day).and_then(Option::as_ref).and_then(|g| g.worth_in(None));
    held.or_else(|| price_on(p, day)).is_some_and(|price| price < 0.0)
}

/// One of the opponent's players over the week.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SourceOpponent {
    pub id: i64,
    pub name: String,
    pub avg: f64,
    /// In an active slot on the opponent's board today.
    pub active: bool,
    pub games: Vec<Option<DayGame>>,
    pub team: String,
    pub nba_id: Option<i64>,
    /// Today's lineup slot ("PG", "UT", "BE", "IR").
    pub slot: String,
    pub injury: Option<String>,
}

impl SourceOpponent {
    /// What he is expected to add in a game of his in a slot for a kind of player. He is on no board of ours, so the
    /// price of the day is the sport's model's own.
    pub fn worth_in(&self, game: &DayGame, kind: Option<usize>) -> f64 {
        let night = || game.in_it().or_else(|| game.night.map(|n| crate::round(n.expected(), 2)));
        game.worth_in(kind).or_else(night).unwrap_or(self.avg)
    }
}

/// A side's name and its score so far.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "SourceSide")]
pub struct Side {
    pub name: String,
    pub current: Option<f64>,
}

/// One thing for each side of the matchup: yours and your opponent's.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PerSide<T> {
    pub you: T,
    pub opp: T,
}

/// What a `PerSide` of this is called in the contract: a generic type has no name of its own there.
trait EachSide: JsonSchema {
    const NAME: &'static str;
}

impl EachSide for f64 {
    const NAME: &'static str = "PointsPerSide";
}

impl EachSide for u32 {
    const NAME: &'static str = "CountPerSide";
}

impl EachSide for bool {
    const NAME: &'static str = "FlagPerSide";
}

impl EachSide for Vec<Option<f64>> {
    const NAME: &'static str = "DailyPointsPerSide";
}

impl EachSide for Vec<Option<Stood>> {
    const NAME: &'static str = "DailyLineupsPerSide";
}

impl<T: EachSide> JsonSchema for PerSide<T> {
    fn schema_name() -> Cow<'static, str> {
        T::NAME.into()
    }

    fn json_schema(types: &mut SchemaGenerator) -> Schema {
        let side = types.subschema_for::<T>();
        json_schema!({
            "description": "One thing for each side of the matchup: yours and your opponent's.",
            "type": "object",
            "properties": {"you": side, "opp": side},
            "required": ["you", "opp"],
        })
    }
}

/// Players on a finished day's lineup who have left the roster since, by side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "GonePlayers")]
pub struct Gone {
    pub mine: Vec<SourcePlayer>,
    pub opp: Vec<SourceOpponent>,
}

/// One of the league's categories.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatchupCategory {
    pub key: String,
    pub label: String,
    pub higher_is_better: bool,
    pub is_rate: bool,
    /// What a rate is worked out from, in a sport whose lines hold only counts (`of_counts`).
    #[serde(skip)]
    pub made_of: Option<Category>,
}

impl MatchupCategory {
    /// What a side has of the category on a line that holds counts by their keys, as every sport's but
    /// basketball's does: nothing recorded is 0. A rate with nothing to divide by is 0 where more is better. Where
    /// less is, it is None: who hasn't pitched hasn't the best ERA.
    pub fn of_counts(&self, line: &StatLine) -> Option<f64> {
        let count = |key: &str| line.stats.get(key).copied().unwrap_or(0.0);
        if !self.is_rate {
            return Some(count(&self.key));
        }
        self.made_of.as_ref()?.rate_of(count).or(self.higher_is_better.then_some(0.0))
    }
}

/// One category's totals in the matchup so far.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WeekCategory {
    pub key: String,
    pub you: f64,
    pub opp: f64,
}

/// One side's matchup rows by player id (the first row for each).
fn roster_map(m: Option<&Matchup>, side: Which) -> HashMap<i64, &MatchupPlayer> {
    let Some(m) = m else { return HashMap::new() };
    let team = if side == Which::Yours { &m.your_team } else { &m.opponent_team };
    let mut out = HashMap::new();
    for p in &team.roster {
        out.entry(p.player_id).or_insert(p);
    }
    out
}

fn entry_of(day: &DailyMatchup, side: Which, id: i64) -> Option<&DayEntry> {
    side_of(day, side).roster.iter().find(|p| p.player_id == id)
}

/// A finished day's lineup as it stood: (player id, slot id) pairs.
pub type Stood = Vec<(i64, i64)>;

/// The week's players and days: who is on each roster each day, and each player's game each day.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WeekSource {
    /// The sport whose slot ids it is in; left out when it is basketball's.
    #[serde(default, skip_serializing_if = "Sport::is_default")]
    pub sport: Sport,
    pub period: i64,
    pub days: Vec<WeekDay>,
    pub today_index: Option<usize>,
    pub you: Side,
    pub opp: Side,
    /// Your roster as it stands now.
    pub mine: Vec<SourcePlayer>,
    /// The opponent's roster as it stands now.
    pub opponents: Vec<SourceOpponent>,
    /// The API's totals for finished days.
    pub past_totals: PerSide<Vec<Option<f64>>>,
    /// Each finished day's lineup as it stood, per side, when on record.
    pub past_lineups: PerSide<Vec<Option<Stood>>>,
    /// Players on a finished day's lineup who have left the roster since.
    pub gone: Gone,
    /// Players on a later day's ESPN roster who aren't on today's.
    pub arriving: Vec<SourcePlayer>,
    /// Who is on the roster each day as ESPN holds it (None: a day played or not read). Omitted:
    /// today's roster stands for every day.
    pub on_roster: Option<Vec<Option<Vec<i64>>>>,
    /// Active lineup spots, for teams with no board.
    pub active_slot_count: i64,
    /// "points" or "categories".
    pub format: String,
    pub categories: Vec<MatchupCategory>,
    pub week_categories: Option<Vec<WeekCategory>>,
    /// Both sides' totals behind those, once the matchup read has them.
    #[serde(skip)]
    pub so_far: Option<PerSide<Base>>,
    /// The league's limit on a stat as each side has used it, and its minimum: a baseball league's starts and innings.
    #[serde(skip)]
    pub limit: Option<PerSide<Limit>>,
    #[serde(skip)]
    pub minimum: Option<Minimum>,
}

impl WeekSource {
    /// Each player's games of the week, on both rosters, by his id in the sport's tables.
    pub fn each_games(&mut self, mut with: impl FnMut(Option<i64>, &mut [Option<DayGame>])) {
        self.mine.iter_mut().chain(&mut self.arriving).for_each(|p| with(p.nba_id, &mut p.games));
        self.opponents.iter_mut().for_each(|o| with(o.nba_id, &mut o.games));
    }

    /// Whether the week is won by categories.
    pub fn scores_categories(&self) -> bool {
        self.format == "categories" && !self.categories.is_empty()
    }

    /// The day what is used of a limit so far counts on: today, or the eve of a week to come.
    pub fn used_on(&self) -> Option<NaiveDate> {
        let today = self.today_index.and_then(|t| self.days.get(t)?.on());
        today.or_else(|| self.days.first()?.on()?.pred_opt())
    }

    /// Takes what each of the league's rates is made of, which the matchup's own list leaves out.
    pub fn with_rates(mut self, scored: &[Category]) -> Self {
        for c in self.categories.iter_mut().filter(|c| c.is_rate) {
            c.made_of = scored.iter().find(|s| s.key == c.key).cloned();
        }
        self
    }

    /// Which sides have no total in a category so far: a rate where less is better with nothing to divide by yet,
    /// which the matchup's own numbers say as a 0.
    pub fn without(&self, c: &MatchupCategory) -> PerSide<bool> {
        let none = |b: &Base| c.is_rate && !c.higher_is_better && !b.totals.contains_key(&c.key);
        self.so_far.as_ref().map_or_else(PerSide::default, |s| PerSide { you: none(&s.you), opp: none(&s.opp) })
    }
}

const OUT_STATUSES: [&str; 6] = ["OUT", "O", "IL", "IL+", "SUSPENSION", "INJURY_RESERVE"];
const INACTIVE_SLOT_NAMES: [&str; 5] = ["BE", "BN", "IR", "IL", "IL+"];

pub fn is_out_status(status: Option<&str>) -> bool {
    status.is_some_and(|s| !s.is_empty() && OUT_STATUSES.contains(&s.to_uppercase().as_str()))
}

/// The wider slots a position starts in beside its own. Basketball's combinations (SG/SF, PF/C) are
/// left out: a player has one only when he is listed at it.
fn wider_slots(sport: Sport, position: &str) -> &'static [&'static str] {
    match (sport, position) {
        (Sport::Nba, "PG" | "SG") => &["G"],
        (Sport::Nba, "SF" | "PF") => &["F"],
        (Sport::Nfl, "QB") => &["OP"],
        (Sport::Nfl, "RB") => &["RB/WR", "FLEX", "OP"],
        (Sport::Nfl, "WR") => &["RB/WR", "WR/TE", "FLEX", "OP"],
        (Sport::Nfl, "TE") => &["WR/TE", "FLEX", "OP"],
        (Sport::Nfl, "DT" | "DE") => &["DL", "DP"],
        (Sport::Nfl, "CB" | "S") => &["DB", "DP"],
        (Sport::Nfl, "LB") => &["DP"],
        (Sport::Mlb, "1B" | "3B") => &["1B/3B", "IF", "UTIL"],
        (Sport::Mlb, "2B" | "SS") => &["2B/SS", "IF", "UTIL"],
        (Sport::Mlb, "LF" | "CF" | "RF") => &["OF", "UTIL"],
        (Sport::Mlb, "C" | "DH" | "OF") => &["UTIL"],
        (Sport::Mlb, "SP" | "RP") => &["P"],
        _ => &[],
    }
}

/// Whether a lineup slot, by name, takes a player listed at a position: his own slot, the wider ones that
/// take him and the ones named for two of those (basketball's SG/SF, F/C).
pub(crate) fn admits(sport: Sport, slot: &str, position: &str) -> bool {
    let slots = sport.slots();
    if !slots.is_position(position) {
        return false;
    }
    let his = slots_from_positions(sport, &[position]);
    let takes = |name: &str| slots.starting(name).is_some_and(|id| his.contains(&id));
    takes(slot) || (slots.starting(slot).is_some() && slot.split('/').any(takes))
}

/// How many starting spots a team has when no board says.
fn usual_spots(sport: Sport) -> i64 {
    let slots = sport.slots();
    sport.usual_lineup().iter().filter(|(id, _)| slots.is_active(*id)).map(|(_, count)| count).sum()
}

/// The active slot ids of the positions and slots a player is listed at: ["PG", "SG"] is PG, SG, G and
/// UT. In basketball UT is always among them (anyone can play it); in football a kicker has no slot but
/// his own.
pub fn slots_from_positions(sport: Sport, names: &[&str]) -> Vec<i64> {
    let slots = sport.slots();
    let mut ids: Vec<i64> = Vec::new();
    for n in names {
        let name = n.trim().to_uppercase();
        ids.extend(slots.starting(&name));
        ids.extend(wider_slots(sport, &name).iter().filter_map(|wide| slots.starting(wide)));
    }
    ids.extend(sport.anyones_slot());
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// More letters than the name of any position has ("D/ST" is four), with room for a space or two.
const LONGEST_POSITION: usize = 8;

/// The positions a text lists, one by one: "PG/SG" is two. A position's own name can hold the slash:
/// "RB/D/ST" is two as well.
pub(crate) fn listed_positions(sport: Sport, text: &str) -> Vec<&str> {
    let one = |p: &str| sport.slots().is_position(&p.trim().to_uppercase());
    let mut out = Vec::new();
    for mut rest in text.split(',') {
        loop {
            // The longest start of it that is a position, else as far as the first slash. No name is longer
            // than a few letters, so what is further along a long text isn't read again and again.
            let ends = || rest.match_indices('/').map(|(at, _)| at).chain([rest.len()]);
            let near = ends().take_while(|&end| end <= LONGEST_POSITION);
            let Some(end) = near.filter(|&end| one(&rest[..end])).last().or_else(|| ends().next()) else { break };
            out.push(&rest[..end]);
            match rest.get(end + 1..) {
                Some(more) => rest = more,
                None => break,
            }
        }
    }
    out
}

/// The leading run of ASCII digits in `s`, and the rest.
fn digits(s: &str) -> (&str, &str) {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s.split_at(end)
}

/// `PT(\d+)M([\d.]+)S` anywhere in the clock: minutes and seconds as written.
fn iso_clock(clock: &str) -> Option<(&str, &str)> {
    let mut from = 0;
    while let Some(at) = clock[from..].find("PT") {
        let rest = &clock[from + at + 2..];
        let (m, after) = digits(rest);
        if !m.is_empty() {
            if let Some(after) = after.strip_prefix('M') {
                let end = after.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(after.len());
                let (s, tail) = after.split_at(end);
                if !s.is_empty() && tail.starts_with('S') {
                    return Some((m, s));
                }
            }
        }
        from += at + 2;
    }
    None
}

/// `^(\d{1,2}):(\d{2})`: minutes and seconds as written.
fn plain_clock(clock: &str) -> Option<(&str, &str)> {
    let (m, rest) = digits(clock);
    if m.is_empty() || m.len() > 2 {
        return None;
    }
    let rest = rest.strip_prefix(':')?;
    let s = rest.get(..2)?;
    s.chars().all(|c| c.is_ascii_digit()).then_some((m, s))
}

/// JavaScript's `Number(s)`: a decimal number, NaN when it isn't one.
fn js_number(s: &str) -> f64 {
    s.parse::<f64>().unwrap_or(f64::NAN)
}

/// "PT04M12.00S" / "4:12" with the period -> ("Q3 4:12", the share of the game left). A quarter with no
/// clock is taken as half over, and so is an inning, which never has one, and a game whose inning isn't known.
pub fn live_clock(sport: Sport, period: Option<i64>, clock: Option<&str>) -> (String, f64) {
    if sport == Sport::Mlb && period.is_none() {
        return ("LIVE".to_string(), 0.5);
    }
    let (periods, period_minutes) = sport.periods();
    let game_minutes = periods as f64 * period_minutes;
    let q = period.unwrap_or(1);
    let clock = clock.unwrap_or("");
    let mut minutes = period_minutes / 2.0;
    let mut label = String::new();
    if let Some((m, s)) = iso_clock(clock) {
        minutes = js_number(m) + js_number(s) / 60.0;
        label = format!("{}:{:02}", js_number(m), js_number(s).floor());
    } else if let Some((m, s)) = plain_clock(clock) {
        minutes = js_number(m) + js_number(s) / 60.0;
        label = format!("{}:{}", js_number(m), s);
    }
    let named = if sport == Sport::Mlb {
        format!("INN {q}")
    } else if q > periods {
        format!("OT{}", if q - periods > 1 { (q - periods).to_string() } else { String::new() })
    } else {
        format!("Q{q}")
    };
    let periods_left = (periods - q).max(0) as f64;
    let left = (periods_left * period_minutes + minutes) / game_minutes;
    let label = if label.is_empty() { named } else { format!("{named} {label}") };
    (label, left.clamp(0.0, 1.0))
}

/// The period's days, in order.
pub fn week_days(week: &WeeklyMatchup) -> Vec<WeekDay> {
    let mut days: Vec<&DailyMatchup> = week.days.iter().collect();
    days.sort_by_key(|d| d.day_index);
    days.iter()
        .enumerate()
        .map(|(i, d)| WeekDay {
            index: i,
            date: d.date.clone(),
            dow: d.day_of_week.clone(),
            kind: match d.day_type.as_str() {
                "past" => DayKind::Past,
                "today" => DayKind::Today,
                _ => DayKind::Future,
            },
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Yours,
    Theirs,
}

fn side_of(day: &DailyMatchup, side: Which) -> &DailyTeam {
    match side {
        Which::Yours => &day.your_team,
        Which::Theirs => &day.opponent_team,
    }
}

/// A finished day's lineup as it stood, or None when today's roster stood in for it. ESPN's own slots
/// count no more than the bench does, and sit there.
fn stood_lineup(day: &DailyMatchup, side: Which, sport: Sport) -> Option<Stood> {
    let slots = sport.slots();
    let team = side_of(day, side);
    match team.roster_source.as_deref() {
        None | Some("current") => return None,
        _ => {}
    }
    let mut out: Stood = Vec::new();
    for p in &team.roster {
        let (true, Some(slot)) = (p.is_past(), p.lineup_slot_id) else { continue };
        let slot = if slots.touches(slot) { slot } else { slots.bench() };
        match out.iter_mut().find(|(id, _)| *id == p.player_id) {
            Some(entry) => entry.1 = slot,
            None => out.push((p.player_id, slot)),
        }
    }
    Some(out)
}

/// A box score's stats besides its columns. `threes`: the threes he tried, where the league scores them.
fn with_threes(stats: &BTreeMap<String, f64>, threes: Option<f64>) -> BTreeMap<String, f64> {
    let threes = threes.map(|tried| ("fg3a".to_string(), tried));
    stats.clone().into_iter().chain(threes).collect()
}

/// `threes`: with the threes he tried.
fn past_line(p: &DayEntry, threes: bool) -> Option<StatLine> {
    let z = |v: Option<f64>| v.unwrap_or(0.0);
    p.has_line().then(|| StatLine {
        min: p.min,
        pts: z(p.pts),
        reb: z(p.reb),
        ast: z(p.ast),
        stl: z(p.stl),
        blk: z(p.blk),
        tov: z(p.tov),
        fgm: z(p.fgm),
        fga: z(p.fga),
        ftm: z(p.ftm),
        fta: z(p.fta),
        fg3m: z(p.fg3m),
        stats: with_threes(&p.stats, p.fg3a.filter(|_| threes)),
    })
}

/// Today's game as live's row has it, when it has one. `game` is the game as the schedule has it; `threes` as
/// `past_line`'s. In baseball most pitchers sit out most games: a row with nothing on it once the game is over is
/// one who did, who is then as a player with no box score on a day gone by.
fn live_game(p: Option<&MatchupPlayer>, game: DayGame, sport: Sport, threes: bool) -> Option<DayGame> {
    let live = p?.live.as_ref()?;
    let status = if live.game_status >= 3 {
        GameStatus::Final
    } else if live.game_status == 2 {
        GameStatus::Live
    } else {
        GameStatus::Scheduled
    };
    let clock = (status == GameStatus::Live).then(|| live_clock(sport, live.period, live.game_clock.as_deref()));
    let scheduled = status == GameStatus::Scheduled;
    let sat_out = sport == Sport::Mlb && status == GameStatus::Final && live.stats.is_empty();
    let played = !scheduled && !sat_out;
    Some(DayGame {
        status,
        fpts: played.then_some(live.live_fpts),
        clock: clock.as_ref().map(|c| c.0.clone()),
        on_court: status == GameStatus::Live && live.on_court,
        remaining: match status {
            GameStatus::Final => 0.0,
            GameStatus::Live => clock.as_ref().map_or(1.0, |c| c.1),
            GameStatus::Scheduled => 1.0,
        },
        out: scheduled && game.out,
        line: played.then(|| StatLine {
            min: Some(live.live_min),
            pts: live.live_pts,
            reb: live.live_reb,
            ast: live.live_ast,
            stl: live.live_stl,
            blk: live.live_blk,
            tov: live.live_tov,
            fgm: live.live_fgm,
            fga: live.live_fga,
            ftm: live.live_ftm,
            fta: live.live_fta,
            fg3m: live.live_fg3m,
            stats: with_threes(&live.stats, live.live_fg3a.filter(|_| threes)),
        }),
        ..game
    })
}

/// A day's game as that day's board lists it.
fn board_game(p: Option<&LineupPlayer>) -> Option<DayGame> {
    let p = p.filter(|p| p.has_game_today)?;
    let out = is_out_status(p.injury_status.as_deref());
    Some(DayGame::scheduled(p.opponent.clone(), p.game_time_et.clone(), p.game_date.clone(), out))
}

/// Ids in first-seen order.
#[derive(Default)]
struct Ordered {
    ids: Vec<i64>,
    seen: HashSet<i64>,
}

impl Ordered {
    fn add(&mut self, id: i64) {
        if self.seen.insert(id) {
            self.ids.push(id);
        }
    }
}

/// The week's players and days from the facts (`sourceFromApi`), with our verdicts laid over the
/// games left (`withVerdicts`). `board` and `boards` are the facts' unless the caller passes the
/// boards as a what-if leaves them (a staged drop gone from them).
pub fn source_from_facts(
    facts: &Facts,
    board: Option<&LineupState>,
    boards: Option<&[Option<LineupState>]>,
) -> WeekSource {
    let week = &facts.week;
    let sport = board.map_or(facts.sport, |b| b.sport);
    let table = sport.slots();
    let live = facts.live.as_ref();
    let matchup = facts.matchup.as_ref();
    let mut sorted: Vec<&DailyMatchup> = week.days.iter().collect();
    sorted.sort_by_key(|d| d.day_index);
    let days = week_days(week);
    let today = days.iter().find(|d| d.kind == DayKind::Today).map(|d| d.index);
    let n = days.len();

    let board_by_id: HashMap<i64, &LineupPlayer> =
        board.map(|b| b.players.iter().map(|p| (p.player_id, p)).collect()).unwrap_or_default();
    let live_mine = roster_map(live, Which::Yours);
    let live_opp = roster_map(live, Which::Theirs);
    // Live's rows carry every field of /matchups/current's; current's stand in when live hasn't answered.
    let rows = live.or(matchup);
    let match_mine = roster_map(rows, Which::Yours);
    let match_opp = roster_map(rows, Which::Theirs);

    let ended = week.ended.as_ref();
    let comparison = match ended {
        Some(e) => e.category_comparison.as_ref().filter(|_| e.scoring_format == "categories"),
        None => live
            .and_then(|l| l.category_comparison.as_ref())
            .or_else(|| matchup.and_then(|m| m.category_comparison.as_ref())),
    };
    let threes = comparison.is_some_and(|c| c.items.iter().any(|i| ["fg3_pct", "fg3a"].contains(&i.key.as_str())));

    let today_date = today.map(|t| days[t].date.as_str());
    // The board is the lineup for the day it names; a week read across ESPN's 3 AM rollover calls another day today.
    let board_on_today = match (board.and_then(|b| b.nba_date.as_deref()), today_date) {
        (Some(on), Some(t)) => on == t,
        _ => true,
    };
    // Live's box scores are one day's: from the rollover until post-game that is still last night.
    let live_on_today = match (live.and_then(|l| l.game_date.as_deref()), today) {
        (Some(on), Some(t)) => days[t].covers(on, sport),
        _ => true,
    };

    let first_entry = |side: Which, id: i64| -> Option<&DayEntry> { sorted.iter().find_map(|d| entry_of(d, side, id)) };

    let today_game = |id: i64,
                      entry: Option<&DayEntry>,
                      live_row: Option<&MatchupPlayer>,
                      injury: Option<&str>|
     -> Option<DayGame> {
        let b = if board_on_today { board_by_id.get(&id).copied() } else { None };
        // Your board says whom he plays; for the opponent's players only the week's own entry does.
        let opp = b.and_then(|b| b.opponent.clone()).or_else(|| entry.and_then(|e| e.opponent.clone()));
        let time = b.and_then(|b| b.game_time_et.clone()).or_else(|| entry.and_then(|e| e.game_time_et.clone()));
        let date = b.and_then(|b| b.game_date.clone()).or_else(|| entry.and_then(|e| e.game_date.clone()));
        let game = DayGame::scheduled(opp, time, date, is_out_status(injury));
        if live_on_today {
            if let Some(g) = live_game(live_row, game.clone(), sport, threes) {
                return Some(g);
            }
        }
        let has_game = match (b, entry) {
            (Some(b), _) => b.has_game_today,
            (None, Some(e)) => e.had_game.or(e.has_game).unwrap_or(false),
            (None, None) => false,
        };
        if !has_game {
            return None;
        }
        if let Some(played) = entry.filter(|e| e.is_past() && e.has_line()) {
            return Some(DayGame {
                status: GameStatus::Final,
                fpts: played.fpts,
                remaining: 0.0,
                out: false,
                line: past_line(played, threes),
                ..game
            });
        }
        Some(game)
    };

    let day_game =
        |id: i64, side: Which, i: usize, live_row: Option<&MatchupPlayer>, injury: Option<&str>| -> Option<DayGame> {
            let d = sorted[i];
            let entry = entry_of(d, side, id);
            if days[i].kind == DayKind::Today {
                return today_game(id, entry, live_row, injury);
            }
            let e = entry?;
            if e.is_past() {
                if e.had_game != Some(true) {
                    return None;
                }
                return Some(DayGame {
                    status: GameStatus::Final,
                    fpts: e.fpts,
                    remaining: 0.0,
                    line: past_line(e, threes),
                    ..DayGame::scheduled(None, None, e.game_date.clone(), false)
                });
            }
            if e.has_game != Some(true) {
                return None;
            }
            Some(DayGame::scheduled(
                e.opponent.clone(),
                e.game_time_et.clone(),
                e.game_date.clone(),
                is_out_status(e.injury_status.as_deref()),
            ))
        };
    let games_for =
        |id: i64, side: Which, live_row: Option<&MatchupPlayer>, injury: Option<&str>| -> Vec<Option<DayGame>> {
            let on = |i: usize| {
                let mut game = day_game(id, side, i, live_row, injury)?;
                // What the asker says the day holds for him; else the sport's model is asked (`week::worth`).
                if let Some(holds) = entry_of(sorted[i], side, id).map(|e| &e.holds).filter(|holds| !holds.is_empty()) {
                    game.hold(Holds::said(holds, &game, sport));
                }
                Some(game)
            };
            (0..sorted.len()).map(on).collect()
        };

    let past_lineups = PerSide {
        you: sorted
            .iter()
            .enumerate()
            .map(|(i, d)| (days[i].kind == DayKind::Past).then(|| stood_lineup(d, Which::Yours, sport)).flatten())
            .collect(),
        opp: sorted
            .iter()
            .enumerate()
            .map(|(i, d)| (days[i].kind == DayKind::Past).then(|| stood_lineup(d, Which::Theirs, sport)).flatten())
            .collect(),
    };

    // Who is on a roster now: the board (yours), the matchup's rows, and the week's own today and later days.
    let rostered_now = |side: Which, extra: Vec<i64>| -> HashSet<i64> {
        let mut ids: HashSet<i64> = extra.into_iter().collect();
        if let Some(r) = rows {
            let team = if side == Which::Yours { &r.your_team } else { &r.opponent_team };
            ids.extend(team.roster.iter().map(|p| p.player_id));
        }
        for (i, d) in sorted.iter().enumerate() {
            if days[i].kind != DayKind::Past {
                ids.extend(side_of(d, side).roster.iter().map(|p| p.player_id));
            }
        }
        ids
    };
    let mine_ids_now =
        rostered_now(Which::Yours, board.map(|b| b.players.iter().map(|p| p.player_id).collect()).unwrap_or_default());
    let opp_ids_now = rostered_now(Which::Theirs, Vec::new());
    // Nothing to tell by (a week of past days with no roster read): nobody is called gone.
    let mine_now = |id: i64| mine_ids_now.is_empty() || mine_ids_now.contains(&id);
    let opp_now = |id: i64| opp_ids_now.is_empty() || opp_ids_now.contains(&id);

    // ---- your roster: the board first, then anyone the matchup or week lists ----
    let mut mine_ids = Ordered::default();
    if let Some(b) = board {
        b.players.iter().for_each(|p| mine_ids.add(p.player_id));
    }
    if let Some(r) = rows {
        r.your_team.roster.iter().for_each(|p| mine_ids.add(p.player_id));
    }
    for d in &sorted {
        d.your_team.roster.iter().for_each(|p| mine_ids.add(p.player_id));
    }

    // ---- each unplayed day's roster, from the day's own board ----
    let roster_boards: Vec<Option<&LineupState>> = days
        .iter()
        .map(|d| {
            if d.kind == DayKind::Past {
                return None;
            }
            let own = boards.and_then(|bs| bs.get(d.index)).and_then(|b| b.as_ref());
            let b = own.or(if Some(d.index) == today && board_on_today { board } else { None })?;
            match b.nba_date.as_deref() {
                Some(on) if on != d.date => None,
                _ => Some(b),
            }
        })
        .collect();
    let on_roster: Vec<Option<Vec<i64>>> =
        roster_boards.iter().map(|b| b.map(|b| b.players.iter().map(|p| p.player_id).collect())).collect();
    // The latest unplayed day's board that lists him (a pickup ESPN has from a later day).
    let later_board_entry =
        |id: i64| roster_boards.iter().rev().flatten().find_map(|b| b.players.iter().find(|p| p.player_id == id));
    let nights_of = |id: i64| -> Option<Vec<Option<f64>>> {
        let nights: Vec<Option<f64>> = roster_boards
            .iter()
            .map(|b| b.and_then(|b| b.players.iter().find(|p| p.player_id == id)).and_then(|p| p.live_night))
            .collect();
        nights.iter().any(Option::is_some).then_some(nights)
    };

    let mine: Vec<SourcePlayer> = mine_ids
        .ids
        .iter()
        .map(|&id| {
            let b = board_by_id.get(&id).copied();
            let m = match_mine.get(&id).copied();
            let w = first_entry(Which::Yours, id);
            let live_row = live_mine.get(&id).copied();
            let injury = b
                .and_then(|b| b.injury_status.clone())
                .or_else(|| m.and_then(|m| m.injury_status.clone()))
                .or_else(|| w.filter(|w| !w.is_past()).and_then(|w| w.injury_status.clone()));
            let position = m.map(|m| m.position.clone()).or_else(|| w.map(|w| w.position.clone())).unwrap_or_default();
            SourcePlayer {
                id,
                name: b
                    .map(|b| b.name.clone())
                    .or_else(|| m.map(|m| m.name.clone()))
                    .or_else(|| w.map(|w| w.name.clone()))
                    .unwrap_or_else(|| format!("Player {id}")),
                team: b
                    .map(|b| b.team.clone())
                    .or_else(|| m.map(|m| m.team.clone()))
                    .or_else(|| w.map(|w| w.team.clone()))
                    .unwrap_or_default(),
                nba_id: b
                    .and_then(|b| b.nba_player_id)
                    .or_else(|| m.and_then(|m| m.nba_player_id))
                    .or_else(|| w.and_then(|w| w.nba_player_id)),
                avg: b
                    .map(|b| b.avg_points)
                    .or_else(|| m.and_then(|m| m.avg_points))
                    .or_else(|| later_board_entry(id).map(|p| p.avg_points))
                    .unwrap_or(0.0),
                day_avg: nights_of(id),
                season: b.and_then(|b| b.live_season),
                eligible: match b {
                    Some(b) => b.eligible_slot_ids.iter().copied().filter(|s| table.is_active(*s)).collect(),
                    None => slots_from_positions(sport, &listed_positions(sport, &position)),
                },
                games: games_for(id, Which::Yours, live_row, injury.as_deref()),
                injury,
            }
        })
        .collect();

    // Players only a later day's board lists, not on the roster today; the latest board names him.
    let mut arrivals: Vec<(i64, &LineupPlayer)> = Vec::new();
    for b in roster_boards.iter().flatten() {
        for p in &b.players {
            if mine_now(p.player_id) {
                continue;
            }
            match arrivals.iter_mut().find(|(id, _)| *id == p.player_id) {
                Some(entry) => entry.1 = p,
                None => arrivals.push((p.player_id, p)),
            }
        }
    }
    let arrival_ids: HashSet<i64> = arrivals.iter().map(|(id, _)| *id).collect();
    let mine_by_id: HashMap<i64, &SourcePlayer> = mine.iter().map(|p| (p.id, p)).collect();
    let arriving: Vec<SourcePlayer> = arrivals
        .iter()
        .map(|(id, p)| SourcePlayer {
            id: *id,
            name: p.name.clone(),
            team: p.team.clone(),
            nba_id: p.nba_player_id,
            avg: p.avg_points,
            day_avg: nights_of(*id),
            season: p.live_season,
            injury: p.injury_status.clone(),
            eligible: p.eligible_slot_ids.iter().copied().filter(|s| table.is_active(*s)).collect(),
            games: roster_boards
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    if days[i].kind == DayKind::Past {
                        mine_by_id.get(id).and_then(|m| m.games.get(i).cloned().flatten())
                    } else {
                        board_game(b.and_then(|b| b.players.iter().find(|x| x.player_id == *id)))
                    }
                })
                .collect(),
        })
        .collect();

    // ---- the opponent ----
    let mut opp_ids = Ordered::default();
    if let Some(r) = rows {
        r.opponent_team.roster.iter().for_each(|p| opp_ids.add(p.player_id));
    }
    for d in &sorted {
        d.opponent_team.roster.iter().for_each(|p| opp_ids.add(p.player_id));
    }
    let opponents: Vec<SourceOpponent> = opp_ids
        .ids
        .iter()
        .map(|&id| {
            let m = match_opp.get(&id).copied();
            let live_row = live_opp.get(&id).copied();
            let w = first_entry(Which::Theirs, id);
            let slot = live_row
                .and_then(|l| l.lineup_slot.clone())
                .or_else(|| m.and_then(|m| m.lineup_slot.clone()))
                .unwrap_or_else(|| "BE".to_string());
            let injury = live_row
                .and_then(|l| l.injury_status.clone())
                .or_else(|| m.and_then(|m| m.injury_status.clone()))
                .or_else(|| w.filter(|w| !w.is_past()).and_then(|w| w.injury_status.clone()));
            SourceOpponent {
                id,
                name: m
                    .map(|m| m.name.clone())
                    .or_else(|| live_row.map(|l| l.name.clone()))
                    .or_else(|| w.map(|w| w.name.clone()))
                    .unwrap_or_else(|| format!("Player {id}")),
                avg: m.and_then(|m| m.avg_points).or_else(|| live_row.and_then(|l| l.avg_points)).unwrap_or(0.0),
                active: !INACTIVE_SLOT_NAMES.contains(&slot.to_uppercase().as_str()),
                games: games_for(id, Which::Theirs, live_row, injury.as_deref()),
                team: m
                    .map(|m| m.team.clone())
                    .or_else(|| live_row.map(|l| l.team.clone()))
                    .or_else(|| w.map(|w| w.team.clone()))
                    .unwrap_or_default(),
                nba_id: m
                    .and_then(|m| m.nba_player_id)
                    .or_else(|| live_row.and_then(|l| l.nba_player_id))
                    .or_else(|| w.and_then(|w| w.nba_player_id)),
                slot,
                injury,
            }
        })
        .collect();

    let active_slot_count = match board {
        Some(b) => b.slots.iter().filter(|s| table.is_active(s.slot_id)).map(|s| s.count).sum(),
        None => usual_spots(sport),
    };
    let team_name = |side: Which| -> String {
        if let Some(e) = ended {
            return if side == Which::Yours { &e.your_team_name } else { &e.opponent_team_name }.clone();
        }
        let from = |m: Option<&Matchup>| {
            m.map(|m| if side == Which::Yours { &m.your_team } else { &m.opponent_team }.team_name.clone())
        };
        from(live)
            .or_else(|| from(matchup))
            .or_else(|| sorted.first().map(|d| side_of(d, side).team_name.clone()))
            .unwrap_or_else(|| if side == Which::Yours { "You".into() } else { "Opponent".into() })
    };
    let current = |side: Which| -> Option<f64> {
        if let Some(e) = ended {
            return Some(if side == Which::Yours { e.your_score } else { e.opponent_score });
        }
        let from = |m: Option<&Matchup>| {
            m.and_then(|m| if side == Which::Yours { &m.your_team } else { &m.opponent_team }.current_score)
        };
        if live.is_some() {
            from(live)
        } else {
            from(matchup)
        }
    };
    let past_totals = |side: Which| -> Vec<Option<f64>> {
        sorted
            .iter()
            .enumerate()
            .map(|(i, d)| if days[i].kind == DayKind::Past { side_of(d, side).total_fpts } else { None })
            .collect()
    };
    let format = match (ended, live) {
        (Some(e), _) => Some(e.scoring_format.clone()),
        (None, Some(l)) => l.scoring_format.clone(),
        (None, None) => matchup.and_then(|m| m.scoring_format.clone()),
    };

    let source = WeekSource {
        sport,
        period: week.matchup_period,
        today_index: today,
        you: Side { name: team_name(Which::Yours), current: current(Which::Yours) },
        opp: Side { name: team_name(Which::Theirs), current: current(Which::Theirs) },
        mine: mine.iter().filter(|p| mine_now(p.id)).cloned().collect(),
        opponents: opponents.iter().filter(|o| opp_now(o.id)).cloned().collect(),
        past_totals: PerSide { you: past_totals(Which::Yours), opp: past_totals(Which::Theirs) },
        past_lineups,
        gone: Gone {
            mine: mine.iter().filter(|p| !mine_now(p.id) && !arrival_ids.contains(&p.id)).cloned().collect(),
            opp: opponents.iter().filter(|o| !opp_now(o.id)).cloned().collect(),
        },
        arriving,
        on_roster: boards.map(|_| on_roster),
        active_slot_count: if n > 0 { active_slot_count } else { usual_spots(sport) },
        format: if format.as_deref() == Some("categories") { "categories".into() } else { "points".into() },
        categories: comparison
            .map(|c| {
                c.items
                    .iter()
                    .map(|i| MatchupCategory {
                        key: i.key.clone(),
                        label: i.label.clone(),
                        higher_is_better: i.higher_is_better,
                        is_rate: i.is_rate,
                        made_of: None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        week_categories: comparison
            .map(|c| c.items.iter().map(|i| WeekCategory { key: i.key.clone(), you: i.you, opp: i.opp }).collect()),
        so_far: rows.and_then(|m| {
            let (you, opp) = (m.your_team.categories.clone(), m.opponent_team.categories.clone());
            Some(PerSide { you: you?, opp: opp? })
        }),
        limit: rows.and_then(|m| m.limit.as_ref()).map(MatchupLimit::both_sides),
        minimum: rows.and_then(|m| m.minimum.as_ref()).map(MatchupMinimum::both_sides),
        days,
    };
    with_verdicts(source, &facts.verdicts)
}

fn ruling_of(v: &Verdict) -> Ruling {
    Ruling {
        verdict: v.verdict.clone(),
        decided_by: v.decided_by.clone(),
        reason: v.reason.clone(),
        expected_return: v.expected_return.clone(),
        changed_at: v.changed_at.clone(),
    }
}

/// Today's verdict as the player's status word; ESPN's own where it says out with more.
fn status_of(verdict: &str, espn: Option<&str>) -> Option<String> {
    if verdict == "out" && is_out_status(espn) {
        return espn.map(str::to_string);
    }
    Some(
        match verdict {
            "out" => "OUT",
            "doubtful" => "DOUBTFUL",
            "questionable" => "QUESTIONABLE",
            "day_to_day" => "DAY_TO_DAY",
            "probable" => "PROBABLE",
            "available" => "ACTIVE",
            other => return Some(other.to_uppercase()),
        }
        .to_string(),
    )
}

/// The verdict on a player's game: the one for the game's own date where it has one, else for its lineup
/// day's.
fn verdict_on<'a>(
    verdicts: &HashMap<(i64, &'a str), &'a Verdict>,
    nba: i64,
    game: Option<&DayGame>,
    day: &WeekDay,
) -> Option<&'a Verdict> {
    let own = game.and_then(|g| g.date.as_deref()).and_then(|date| verdicts.get(&(nba, date)));
    own.or_else(|| verdicts.get(&(nba, day.date.as_str()))).copied()
}

/// Our verdicts laid over the unplayed games of both rosters: a game not yet tipped is out
/// exactly when our verdict says so, every game we hold one on carries it, and today's becomes the
/// player's status word.
pub fn with_verdicts(mut source: WeekSource, verdicts: &[Verdict]) -> WeekSource {
    if verdicts.is_empty() {
        return source;
    }
    let by_key: HashMap<(i64, &str), &Verdict> =
        verdicts.iter().map(|v| ((v.nba_player_id, v.game_date.as_str()), v)).collect();
    let days = source.days.clone();
    let today = source.today_index.and_then(|t| Some((t, days.get(t)?)));
    let overlay = |nba_id: Option<i64>, injury: &mut Option<String>, games: &mut [Option<DayGame>]| {
        let Some(nba) = nba_id else { return };
        for (i, g) in games.iter_mut().enumerate() {
            let (Some(g), Some(d)) = (g.as_mut(), days.get(i)) else { continue };
            if d.kind == DayKind::Past {
                continue;
            }
            if let Some(v) = verdict_on(&by_key, nba, Some(g), d) {
                g.out = g.status == GameStatus::Scheduled && v.verdict == "out";
                g.ruling = Some(ruling_of(v));
            }
        }
        let todays = |(t, day)| verdict_on(&by_key, nba, games.get(t).and_then(Option::as_ref), day);
        if let Some(now) = today.and_then(todays) {
            *injury = status_of(&now.verdict, injury.as_deref());
        }
    };
    for p in &mut source.mine {
        overlay(p.nba_id, &mut p.injury, &mut p.games);
    }
    for o in &mut source.opponents {
        overlay(o.nba_id, &mut o.injury, &mut o.games);
    }
    for p in &mut source.arriving {
        overlay(p.nba_id, &mut p.injury, &mut p.games);
    }
    source
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_read_as_the_desk_reads_them() {
        let clock = |period, clock| live_clock(Sport::Nba, period, clock);
        assert_eq!(clock(Some(3), Some("PT04M12.00S")), ("Q3 4:12".to_string(), (12.0 + 4.0 + 12.0 / 60.0) / 48.0));
        assert_eq!(clock(Some(2), Some("7:05")).0, "Q2 7:05");
        assert_eq!(clock(Some(6), Some("PT00M30.00S")).0, "OT2 0:30");
        assert_eq!(clock(Some(5), None), ("OT".to_string(), 6.0 / 48.0));
        assert_eq!(clock(None, Some("")).0, "Q1");
    }

    #[test]
    fn an_inning_has_no_clock() {
        let clock = |period| live_clock(Sport::Mlb, period, None);
        assert_eq!(clock(Some(1)), ("INN 1".to_string(), 8.5 / 9.0));
        assert_eq!(clock(Some(9)), ("INN 9".to_string(), 0.5 / 9.0));
        // extra innings are always about to end
        assert_eq!(clock(Some(11)), ("INN 11".to_string(), 0.5 / 9.0));
        assert_eq!(clock(None), ("LIVE".to_string(), 0.5));
    }

    #[test]
    fn a_football_quarter_is_fifteen_minutes() {
        let clock = |period, clock| live_clock(Sport::Nfl, period, clock);
        assert_eq!(clock(Some(1), Some("15:00")), ("Q1 15:00".to_string(), 1.0));
        assert_eq!(clock(Some(3), Some("3:00")), ("Q3 3:00".to_string(), 0.3));
        assert_eq!(clock(Some(2), None), ("Q2".to_string(), 37.5 / 60.0));
    }

    #[test]
    fn a_game_in_progress_says_whether_he_is_on_the_court() {
        let game = |game_status, on_court| {
            let live = crate::week::facts::LiveStats { game_status, on_court, period: Some(3), ..Default::default() };
            let row = MatchupPlayer { live: Some(live), ..Default::default() };
            let game =
                live_game(Some(&row), DayGame::scheduled(None, None, None, false), Sport::Nba, false).expect("a game");
            serde_json::to_value(game).expect("it writes").get("onCourt").cloned()
        };
        assert_eq!(game(2, true), Some(true.into()));
        // Left out when he isn't, so an answer is no longer for it.
        assert_eq!(game(2, false), None);
        assert_eq!(game(1, true), None);
        assert_eq!(game(3, true), None);
    }

    #[test]
    fn a_ballgame_over_with_nothing_on_his_line_is_one_he_sat_out() {
        let game = |sport, game_status, stats: &[(&str, f64)]| {
            let stats = stats.iter().map(|(k, v)| (k.to_string(), *v)).collect();
            let live = crate::week::facts::LiveStats { game_status, stats, ..Default::default() };
            let row = MatchupPlayer { live: Some(live), ..Default::default() };
            let game =
                live_game(Some(&row), DayGame::scheduled(None, None, None, false), sport, false).expect("a game");
            (game.status, game.fpts, game.line.is_some())
        };
        assert_eq!(game(Sport::Mlb, 3, &[]), (GameStatus::Final, None, false));
        assert_eq!(game(Sport::Mlb, 3, &[("g", 1.0)]), (GameStatus::Final, Some(0.0), true));
        // While it is on he may still come in, and the other sports have no row for who sat out.
        assert_eq!(game(Sport::Mlb, 2, &[]), (GameStatus::Live, Some(0.0), true));
        assert_eq!(game(Sport::Nfl, 3, &[]), (GameStatus::Final, Some(0.0), true));
    }

    #[test]
    fn a_week_long_lineup_day_covers_its_monday_night() {
        let tuesday = |date: &str| WeekDay { index: 0, date: date.into(), dow: "Tue".into(), kind: DayKind::Today };
        let week = tuesday("2026-09-15");
        assert!(week.covers("2026-09-15", Sport::Nfl) && week.covers("2026-09-21", Sport::Nfl));
        assert!(!week.covers("2026-09-22", Sport::Nfl) && !week.covers("2026-09-14", Sport::Nfl));
        assert!(week.covers("2026-09-15", Sport::Nba) && !week.covers("2026-09-16", Sport::Nba));
    }

    #[test]
    fn a_slot_takes_the_positions_in_its_name() {
        let takes = |sport: Sport, slot: &str| -> Vec<&str> {
            sport.slots().positions().iter().map(String::as_str).filter(|p| admits(sport, slot, p)).collect()
        };
        let basketball = |slot| takes(Sport::Nba, slot);
        assert_eq!(basketball("PF"), ["PF"]);
        assert_eq!(basketball("G"), ["PG", "SG"]);
        assert_eq!(basketball("SG/SF"), ["SG", "SF"]);
        assert_eq!(basketball("G/F"), ["PG", "SG", "SF", "PF"]);
        assert_eq!(basketball("F/C"), ["SF", "PF", "C"]);
        assert_eq!(basketball("PF/C"), ["PF", "C"]);
        assert_eq!(basketball("UT"), ["PG", "SG", "SF", "PF", "C"]);
        assert_eq!(basketball("BE"), Vec::<&str>::new());
        let football = |slot| takes(Sport::Nfl, slot);
        assert_eq!(football("FLEX"), ["RB", "WR", "TE"]);
        assert_eq!(football("RB/WR"), ["RB", "WR"]);
        assert_eq!(football("OP"), ["QB", "RB", "WR", "TE"]);
        assert_eq!(football("D/ST"), ["D/ST"]);
        assert!(!admits(Sport::Nba, "UT", "QB"));
    }

    #[test]
    fn positions_name_their_slots() {
        let slots = |names: &[&str]| slots_from_positions(Sport::Nba, names);
        assert_eq!(slots(&["PG", "SG"]), vec![0, 1, 5, 11]);
        assert_eq!(slots(&["C"]), vec![4, 11]);
        assert_eq!(slots(&["sf ", "x"]), vec![2, 6, 11]);
        assert_eq!(slots(&["SG/SF", "UT"]), vec![7, 11]);
    }

    #[test]
    fn footballs_positions_name_the_slots_espn_gives_them() {
        let slots = |names: &[&str]| slots_from_positions(Sport::Nfl, names);
        assert_eq!(slots(&["QB"]), vec![0, 7]);
        assert_eq!(slots(&["RB"]), vec![2, 3, 7, 23]);
        assert_eq!(slots(&["WR"]), vec![3, 4, 5, 7, 23]);
        assert_eq!(slots(&["TE"]), vec![5, 6, 7, 23]);
        assert_eq!(slots(&["K"]), vec![17]);
        assert_eq!(slots(&listed_positions(Sport::Nfl, "D/ST")), vec![16]);
        assert_eq!(slots(&listed_positions(Sport::Nfl, "RB, WR")), vec![2, 3, 4, 5, 7, 23]);
    }

    #[test]
    fn baseballs_positions_name_the_slots_espn_gives_them() {
        let slots = |names: &[&str]| slots_from_positions(Sport::Mlb, names);
        assert_eq!(slots(&["C"]), vec![0, 12]);
        assert_eq!(slots(&["1B"]), vec![1, 7, 12, 19]);
        assert_eq!(slots(&["SS"]), vec![4, 6, 12, 19]);
        assert_eq!(slots(&["CF"]), vec![5, 9, 12]);
        assert_eq!(slots(&["DH"]), vec![11, 12]);
        assert_eq!(slots(&["SP"]), vec![13, 14]);
        assert_eq!(slots(&["RP"]), vec![13, 15]);
        // the one who does both starts wherever either would
        assert_eq!(slots(&["SP", "DH"]), vec![11, 12, 13, 14]);
        assert!(admits(Sport::Mlb, "2B/SS", "2B") && admits(Sport::Mlb, "OF", "LF"));
        assert!(!admits(Sport::Mlb, "UTIL", "SP") && !admits(Sport::Mlb, "P", "C"));
    }

    #[test]
    fn a_row_lists_its_positions_with_a_comma_or_a_slash() {
        assert_eq!(listed_positions(Sport::Nba, "PG/SG"), ["PG", "SG"]);
        assert_eq!(listed_positions(Sport::Nba, ""), [""]);
        assert_eq!(listed_positions(Sport::Nfl, "RB/D/ST"), ["RB", "D/ST"]);
        assert_eq!(listed_positions(Sport::Nfl, "D/ST/TE,K"), ["D/ST", "TE", "K"]);
        assert_eq!(listed_positions(Sport::Nba, "SF, PF/C"), ["SF", " PF", "C"]);
        for sport in [Sport::Nba, Sport::Nfl] {
            assert!(sport.slots().positions().iter().all(|p| p.len() + 2 <= LONGEST_POSITION));
        }
        // However much is asked for
        assert_eq!(listed_positions(Sport::Nfl, &"D/ST/".repeat(20_000)).len(), 20_001);
    }

    #[test]
    fn out_statuses() {
        assert!(is_out_status(Some("out")));
        assert!(is_out_status(Some("SUSPENSION")));
        assert!(!is_out_status(Some("DAY_TO_DAY")));
        assert!(!is_out_status(None));
    }
}
