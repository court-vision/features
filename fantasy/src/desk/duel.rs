//! The matchup, spot against spot for one day and player by player for the week. A port of the frontend's
//! `lib/matchup-day.ts` and `lib/matchup-week.ts`.
//!
//! Your spots come from the week's grid (each day's own ESPN lineup, or the best one, with any staged
//! moves). The opponent's come from today's lineup slot: the days ahead carry it forward, as ESPN does
//! unless they edit ahead. A finished day sits both sides as they stood when that day's lineups are on
//! record, and reuses today's spots for a side it doesn't. Finished days' totals are ESPN's, never a sum
//! over approximate spots.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};

use schemars::JsonSchema;
use serde::Serialize;
use sport::Sport;

use crate::week::grid::{round1, DayTotal, Seat, SeatGroup, WeekGrid};
use crate::week::source::{
    in_columns, worth_on, DayGame, DayKind, GameStatus, MatchupCategory, PerSide, SourceOpponent, SourcePlayer,
    StatLine, WeekSource,
};

/// One player in a day's duel.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "DuelPlayer")]
#[serde(rename_all = "camelCase")]
pub struct Fighter {
    pub id: i64,
    pub name: String,
    pub team: String,
    pub nba_id: Option<i64>,
    pub injury: Option<String>,
    /// That day's game, with its box score once it has one.
    pub game: Option<DayGame>,
    /// Counts toward the team's day: an active spot, a game, not ruled out.
    pub counts: bool,
    /// Points scored (final or live), else what he is expected to score.
    pub fpts: Option<f64>,
    pub projected: bool,
    /// What he is expected to finish a game that is on with: what he has, and what the rest of it is worth.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_fpts: Option<f64>,
    /// Your side only: put there by a staged move; the free agent a previewed add brings in; moved to
    /// another spot to make room for him; the player that add drops, in a row of his own.
    pub staged: bool,
    pub incoming: bool,
    pub shifted: bool,
    pub outgoing: bool,
}

/// Who is ahead.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Leader {
    You,
    Opp,
    Tie,
}

/// One spot on a day, side against side.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct DuelRow {
    pub key: String,
    pub slot: String,
    pub group: SeatGroup,
    pub you: Option<Fighter>,
    pub opp: Option<Fighter>,
    /// Who leads the spot, by the points that count.
    pub edge: Option<Leader>,
}

/// One side's day in the matchup.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "DuelSideDay")]
#[serde(rename_all = "camelCase")]
pub struct SideDay {
    /// Points so far today, the final of a finished day, none ahead.
    pub actual: Option<f64>,
    /// What today and the days ahead are expected to finish at; a finished day's final.
    pub projected: Option<f64>,
    /// The box scores of the players who count, added up.
    pub line: StatLine,
    pub has_line: bool,
    /// A category league: that with what is expected of the games still to finish (`DayTotal::line`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<StatLine>,
    pub live: usize,
    pub done: usize,
    pub to_play: usize,
}

/// One day of the matchup.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DuelDay {
    pub day: usize,
    pub kind: DayKind,
    pub rows: Vec<DuelRow>,
    pub you: SideDay,
    pub opp: SideDay,
    /// The spots are today's, not the day's own: a finished day with no record, and the opponent's days
    /// ahead.
    pub spots_as_today: PerSide<bool>,
    /// The day, stat by stat.
    pub bars: Vec<StatBar>,
}

/// A slot's name as the desk writes it, whichever provider's word it came in.
pub(crate) fn slot_word(slot: &str) -> String {
    match slot.to_uppercase().as_str() {
        "UTIL" => "UT".to_string(),
        "" | "BN" | "BENCH" => "BE".to_string(),
        "IL" | "IL+" => "IR".to_string(),
        other => other.to_string(),
    }
}

pub(crate) fn group_of(slot: &str) -> SeatGroup {
    match slot {
        "BE" => SeatGroup::Bench,
        "IR" => SeatGroup::Ir,
        _ => SeatGroup::Active,
    }
}

/// Points already on the board from a game: final or live.
fn scored(game: Option<&DayGame>) -> Option<f64> {
    game.filter(|g| g.status != GameStatus::Scheduled).and_then(|g| g.fpts)
}

/// His game counts for nothing, over as it is: he sat it out. Asked of baseball alone, where most pitchers sit out
/// most games; in the others he still stands at his average on a day gone by.
fn sat_out(game: Option<&DayGame>, sport: Sport) -> bool {
    sport == Sport::Mlb && game.is_some_and(|g| g.status == GameStatus::Final && g.no_line())
}

/// He isn't expected to play in a game that isn't over: a pitcher between two starts.
fn rests(game: Option<&DayGame>, kind: Option<usize>) -> bool {
    game.is_some_and(|g| g.status != GameStatus::Final && !g.out && g.rests_in(kind))
}

/// His points that day: scored, else what he is expected to make when he has a game he isn't out of and
/// has no box score from.
fn points(game: Option<&DayGame>, avg: f64) -> Option<f64> {
    scored(game).or_else(|| game.filter(|g| !g.out && g.line.is_none()).map(|_| avg))
}

/// What he is expected to finish a game that is on with.
fn finish(game: Option<&DayGame>, avg: f64) -> Option<f64> {
    let game = game.filter(|g| g.status == GameStatus::Live)?;
    Some(round1(game.fpts.unwrap_or(0.0) + avg * game.remaining))
}

fn game_on(games: &[Option<DayGame>], day: usize) -> Option<&DayGame> {
    games.get(day).and_then(Option::as_ref)
}

/// `kind`: the kind of player his slot is for, if it is a starting one.
fn your_fighter(p: &SourcePlayer, seat: &Seat, day: usize, kind: Option<usize>, sport: Sport) -> Fighter {
    let game = game_on(&p.games, day);
    let sat = sat_out(game, sport) || rests(game, kind);
    let avg = worth_on(p, day, kind);
    let outgoing = seat.outgoing.unwrap_or(false);
    Fighter {
        id: p.id,
        name: p.name.clone(),
        team: p.team.clone(),
        nba_id: p.nba_id,
        injury: p.injury.clone(),
        game: game.map(|g| g.in_slot(kind)),
        counts: !outgoing && !sat && seat.cell.counts && game.is_some_and(|g| !g.out),
        fpts: points(game, avg).filter(|_| !sat),
        projected: !sat && scored(game).is_none(),
        finish_fpts: finish(game, avg).filter(|_| !sat),
        staged: seat.staged,
        incoming: seat.incoming,
        shifted: seat.shifted.unwrap_or(false),
        outgoing,
    }
}

/// `counts`: he is in a starting slot, and the league's limit on starts isn't used up by then.
fn their_fighter(o: &SourceOpponent, day: usize, counts: bool, kind: Option<usize>, sport: Sport) -> Fighter {
    let game = game_on(&o.games, day);
    let sat = sat_out(game, sport) || rests(game, kind);
    let avg = game.map_or(o.avg, |g| o.worth_in(g, kind));
    Fighter {
        id: o.id,
        name: o.name.clone(),
        team: o.team.clone(),
        nba_id: o.nba_id,
        injury: o.injury.clone(),
        game: game.map(|g| g.in_slot(kind)),
        counts: counts && !sat && game.is_some_and(|g| !g.out),
        fpts: points(game, avg).filter(|_| !sat),
        projected: !sat && scored(game).is_none(),
        finish_fpts: finish(game, avg).filter(|_| !sat),
        staged: false,
        incoming: false,
        shifted: false,
        outgoing: false,
    }
}

fn side_day<'a>(fighters: impl Iterator<Item = &'a Fighter>, total: Option<&DayTotal>) -> SideDay {
    let mut out = SideDay {
        actual: total.and_then(|t| t.actual),
        projected: total.and_then(|t| t.projected),
        line: StatLine::NONE,
        has_line: false,
        expected: total.and_then(|t| t.line.clone()),
        live: 0,
        done: 0,
        to_play: 0,
    };
    for game in fighters.filter(|f| f.counts).filter_map(|f| f.game.as_ref()) {
        if let Some(line) = &game.line {
            out.line.add(line, 1.0);
            out.has_line = true;
        }
        match game.status {
            GameStatus::Live => out.live += 1,
            GameStatus::Final => out.done += 1,
            GameStatus::Scheduled => out.to_play += 1,
        }
    }
    out
}

/// Who is ahead in a spot: both counted, more points; one alone leads.
fn edge(you: Option<&Fighter>, opp: Option<&Fighter>) -> Option<Leader> {
    let counted = |f: Option<&Fighter>| f.filter(|f| f.counts).map(|f| f.fpts.unwrap_or(0.0));
    match (counted(you), counted(opp)) {
        (Some(you), Some(opp)) if you > opp => Some(Leader::You),
        (Some(you), Some(opp)) if you < opp => Some(Leader::Opp),
        (Some(_), None) => Some(Leader::You),
        (None, Some(_)) => Some(Leader::Opp),
        _ => None,
    }
}

/// Everyone the grid can seat: your players, those joining or gone this week, and whoever a preview
/// brings in. A free agent a lane picks up twice is the first of the two, whose games cover both.
fn players_by_id<'a>(source: &'a WeekSource, previewed: &'a [SourcePlayer]) -> HashMap<i64, &'a SourcePlayer> {
    let known = source.gone.mine.iter().chain(&source.arriving).chain(&source.mine);
    previewed.iter().rev().chain(known).map(|p| (p.id, p)).collect()
}

/// Every day of the matchup, from the grid on screen. `previewed`: the free agents its preview seats.
pub fn duel_days(source: &WeekSource, grid: &WeekGrid, previewed: &[SourcePlayer]) -> Vec<DuelDay> {
    let players = players_by_id(source, previewed);
    source.days.iter().map(|d| duel_day(source, grid, &players, d.index)).collect()
}

fn duel_day(source: &WeekSource, grid: &WeekGrid, players: &HashMap<i64, &SourcePlayer>, day: usize) -> DuelDay {
    let kind = grid.days.get(day).map_or(DayKind::Future, |d| d.kind);
    // The opponent, seated by that day's slot when a finished day's lineup is on record (nobody added
    // since, everyone dropped since), else by today's, in the order ESPN lists them.
    let stood: Option<HashMap<i64, i64>> = source
        .past_lineups
        .opp
        .get(day)
        .and_then(Option::as_ref)
        .filter(|_| kind == DayKind::Past)
        .map(|lineup| lineup.iter().copied().collect());
    let mut waiting: Vec<(String, VecDeque<&SourceOpponent>)> = Vec::new();
    let mut wait = |slot: String, o| match waiting.iter_mut().find(|(s, _)| *s == slot) {
        Some((_, list)) => list.push_back(o),
        None => waiting.push((slot, VecDeque::from([o]))),
    };
    match &stood {
        Some(stood) => {
            for o in source.opponents.iter().chain(&source.gone.opp) {
                if let Some(&slot) = stood.get(&o.id) {
                    wait(slot_word(&source.sport.slots().name(slot)), o);
                }
            }
        }
        None => source.opponents.iter().for_each(|o| wait(slot_word(&o.slot), o)),
    }

    let table = source.sport.slots();
    let in_time = |o: &SourceOpponent, group| group == SeatGroup::Active && !grid.their_late.contains(&(o.id, day));
    let none = Vec::new();
    let seats = grid.lineups.seats.get(day).unwrap_or(&none);
    let mut rows: Vec<DuelRow> = Vec::with_capacity(grid.lineups.slots.len());
    for (i, def) in grid.lineups.slots.iter().enumerate() {
        let seat = seats.get(i).and_then(Option::as_ref);
        let kind = table.is_active(def.slot_id).then(|| table.player_kind(def.slot_id));
        let you = seat.and_then(|s| Some(your_fighter(players.get(&s.player_id)?, s, day, kind, source.sport)));
        let slot = slot_word(&def.slot);
        let opp = waiting.iter_mut().find(|(s, _)| *s == slot).and_then(|(_, list)| list.pop_front());
        let opp = opp.map(|o| their_fighter(o, day, in_time(o, def.group), kind, source.sport));
        rows.push(DuelRow { key: def.key.clone(), slot: def.slot.clone(), group: def.group, you, opp, edge: None });
    }
    // Opponents in slots your lineup has no row for: rows of their own, after yours.
    for (slot, list) in &waiting {
        let group = group_of(slot);
        for o in list {
            let kind = table.starting(&o.slot).map(|s| table.player_kind(s));
            let opp = Some(their_fighter(o, day, in_time(o, group), kind, source.sport));
            rows.push(DuelRow { key: format!("opp-{}", o.id), slot: slot.clone(), group, you: None, opp, edge: None });
        }
    }
    // Each group together: active, bench, IR, then a previewed add's drop.
    rows.sort_by_key(|r| match r.group {
        SeatGroup::Active => 0,
        SeatGroup::Bench => 1,
        SeatGroup::Ir => 2,
        SeatGroup::Drop => 3,
    });
    for r in &mut rows {
        r.edge = edge(r.you.as_ref(), r.opp.as_ref());
    }

    let you = side_day(rows.iter().filter_map(|r| r.you.as_ref()), grid.you.get(day));
    let opp = side_day(rows.iter().filter_map(|r| r.opp.as_ref()), grid.opp.get(day));
    let past = kind == DayKind::Past;
    let as_today = PerSide {
        you: past && !grid.lineups.as_it_stood.get(day).copied().unwrap_or(false),
        opp: if past { stood.is_none() } else { kind != DayKind::Today },
    };
    let bars = day_bars(source, kind, &you, &opp);
    DuelDay { day, kind, rows, you, opp, spots_as_today: as_today, bars }
}

/// One stat, side against side.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatBar {
    pub key: String,
    pub label: String,
    pub you: f64,
    pub opp: f64,
    pub lower_is_better: bool,
    pub is_rate: bool,
    pub leader: Option<Leader>,
    /// The headline: fantasy points.
    pub headline: bool,
    /// A projection, not a result.
    pub projected: bool,
    /// The sides with no number in it, which is sent as a 0: an ERA before the first out. Nobody leads it. Left out
    /// where both have one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub without: Option<PerSide<bool>>,
}

/// What a points league's days are compared on, after the points themselves.
fn points_stats(sport: Sport) -> Vec<MatchupCategory> {
    let stat = |&(key, label): &(&str, &str)| MatchupCategory {
        key: key.to_string(),
        label: label.to_string(),
        higher_is_better: !["tov", "pass_int", "fum_lost", "er", "p_h"].contains(&key),
        is_rate: key.ends_with("_pct"),
        made_of: None,
    };
    let stats: &[(&str, &str)] = match sport {
        Sport::Nba => &[
            ("pts", "PTS"),
            ("reb", "REB"),
            ("ast", "AST"),
            ("stl", "STL"),
            ("blk", "BLK"),
            ("fg3m", "3PM"),
            ("tov", "TO"),
            ("fg_pct", "FG%"),
            ("ft_pct", "FT%"),
        ],
        Sport::Nfl => &[
            ("pass_yds", "PASS YDS"),
            ("pass_td", "PASS TD"),
            ("rush_yds", "RUSH YDS"),
            ("rush_td", "RUSH TD"),
            ("rec", "REC"),
            ("rec_yds", "REC YDS"),
            ("rec_td", "REC TD"),
            ("pass_int", "INT"),
            ("fum_lost", "FUM"),
        ],
        Sport::Mlb => &[
            ("r", "R"),
            ("tb", "TB"),
            ("rbi", "RBI"),
            ("bb", "BB"),
            ("sb", "SB"),
            ("outs", "OUTS"),
            ("k", "K"),
            ("er", "ER"),
            ("p_h", "HA"),
        ],
    };
    stats.iter().map(stat).collect()
}

fn bar(c: &MatchupCategory, you: f64, opp: f64) -> StatBar {
    let ahead = if c.higher_is_better { you - opp } else { opp - you };
    let leader = if ahead.abs() < 1e-9 {
        None
    } else if ahead > 0.0 {
        Some(Leader::You)
    } else {
        Some(Leader::Opp)
    };
    StatBar {
        key: c.key.clone(),
        label: c.label.clone(),
        you,
        opp,
        lower_is_better: !c.higher_is_better,
        is_rate: c.is_rate,
        leader,
        headline: false,
        projected: false,
        without: None,
    }
}

/// A stat's bar where a side may have no number in it.
fn known_bar(c: &MatchupCategory, you: Option<f64>, opp: Option<f64>) -> StatBar {
    let whole = bar(c, you.unwrap_or(0.0), opp.unwrap_or(0.0));
    if you.is_some() && opp.is_some() {
        return whole;
    }
    StatBar { leader: None, without: Some(PerSide { you: you.is_none(), opp: opp.is_none() }), ..whole }
}

fn points_bar(you: f64, opp: f64, projected: bool) -> StatBar {
    let (key, label) = ("fpts".into(), "FPTS".into());
    let fpts = MatchupCategory { key, label, higher_is_better: true, is_rate: false, made_of: None };
    StatBar { headline: true, projected, ..bar(&fpts, you, opp) }
}

/// A stat's bar off both sides' summed box scores; none when neither has it. A side without it has 0.
fn stat_bar(c: &MatchupCategory, you: &StatLine, opp: &StatLine) -> Option<StatBar> {
    let (you, opp) = (you.stat(&c.key), opp.stat(&c.key));
    (you.is_some() || opp.is_some()).then(|| bar(c, you.unwrap_or(0.0), opp.unwrap_or(0.0)))
}

fn stat_bars(stats: &[MatchupCategory], you: &StatLine, opp: &StatLine) -> Vec<StatBar> {
    stats.iter().filter_map(|c| stat_bar(c, you, opp)).collect()
}

/// A category's bar off both sides' lines. Where those hold counts, every category of the league has one.
fn category_bar(c: &MatchupCategory, you: &StatLine, opp: &StatLine, sport: Sport) -> Option<StatBar> {
    if in_columns(sport) {
        return stat_bar(c, you, opp);
    }
    Some(known_bar(c, c.of_counts(you), c.of_counts(opp)))
}

fn category_bars(source: &WeekSource, you: &StatLine, opp: &StatLine) -> Vec<StatBar> {
    source.categories.iter().filter_map(|c| category_bar(c, you, opp, source.sport)).collect()
}

/// The day's bars: fantasy points first in a points league, then each stat of the players who count. A category
/// league's day ahead has what is expected of them.
fn day_bars(source: &WeekSource, kind: DayKind, you: &SideDay, opp: &SideDay) -> Vec<StatBar> {
    let categories = source.scores_categories();
    let mut out = Vec::new();
    if !categories {
        let ahead = kind == DayKind::Future;
        let points = |s: &SideDay| if ahead { s.projected } else { s.actual }.unwrap_or(0.0);
        out.push(points_bar(points(you), points(opp), ahead));
    }
    if you.has_line || opp.has_line {
        out.extend(if categories {
            category_bars(source, &you.line, &opp.line)
        } else {
            stat_bars(&points_stats(source.sport), &you.line, &opp.line)
        });
    } else if let (DayKind::Future, Some(you), Some(opp)) = (kind, &you.expected, &opp.expected) {
        let bars = category_bars(source, you, opp);
        out.extend(bars.into_iter().map(|b| StatBar { projected: true, ..b }));
    }
    out
}

/// The week's bars: ESPN's own score in a points league or its category scores in a category one, then
/// each stat summed over the days played.
pub fn week_bars(source: &WeekSource, grid: &WeekGrid, days: &[DuelDay]) -> Vec<StatBar> {
    let (mut you, mut opp) = (StatLine::NONE, StatLine::NONE);
    for d in days.iter().filter(|d| d.kind != DayKind::Future) {
        you.add(&d.you.line, 1.0);
        opp.add(&d.opp.line, 1.0);
    }
    if source.scores_categories() {
        let official = |key: &str| source.week_categories.iter().flatten().rev().find(|c| c.key == key);
        let of = |c: &MatchupCategory| match official(&c.key) {
            Some(espn) => {
                let without = source.without(c);
                Some(known_bar(c, (!without.you).then_some(espn.you), (!without.opp).then_some(espn.opp)))
            }
            None => category_bar(c, &you, &opp, source.sport),
        };
        return source.categories.iter().filter_map(of).collect();
    }
    let score =
        points_bar(source.you.current.unwrap_or(grid.now.you), source.opp.current.unwrap_or(grid.now.opp), false);
    std::iter::once(score).chain(stat_bars(&points_stats(source.sport), &you, &opp)).collect()
}

/// What one player has scored for his side this week.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WeekScorer {
    pub id: i64,
    pub name: String,
    pub team: String,
    pub nba_id: Option<i64>,
    /// Points scored in an active spot, a game under way included, and how many games.
    pub counted: f64,
    pub games: usize,
    /// A category league: the box scores of those games, added up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<StatLine>,
    /// Points scored on the bench or IR: shown, never counted.
    pub benched: f64,
    pub bench_games: usize,
    /// A game that counts is under way.
    pub live: bool,
    /// Off the roster since.
    pub gone: bool,
}

/// One side's players over the matchup so far.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct WeekSide {
    /// Best first: counted points, then bench points, then name.
    pub players: Vec<WeekScorer>,
    pub counted: f64,
    pub benched: f64,
}

/// The matchup so far, player by player.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct WeekSummary {
    pub you: WeekSide,
    pub opp: WeekSide,
    /// Some day has been played or is under way.
    pub started: bool,
    /// Finished days whose spots are today's, so who counted there is approximate.
    pub approximate: Vec<usize>,
}

/// The week so far for both sides, from the days of the week as ESPN holds it: a move not yet sent
/// never counted.
pub fn week_summary(source: &WeekSource, days: &[DuelDay]) -> WeekSummary {
    let played: Vec<&DuelDay> = days.iter().filter(|d| d.kind != DayKind::Future).collect();
    let approximate = |d: &&&DuelDay| d.kind == DayKind::Past && (d.spots_as_today.you || d.spots_as_today.opp);
    let gone_you = source.gone.mine.iter().map(|p| p.id).collect();
    let gone_opp = source.gone.opp.iter().map(|p| p.id).collect();
    WeekSummary {
        you: week_side(&played, |r| r.you.as_ref(), &gone_you, source.scores_categories()),
        opp: week_side(&played, |r| r.opp.as_ref(), &gone_opp, source.scores_categories()),
        started: !played.is_empty(),
        approximate: played.iter().filter(approximate).map(|d| d.day).collect(),
    }
}

/// `lines`: with each player's box scores added up, for a category league.
fn week_side(
    days: &[&DuelDay],
    of: impl Fn(&DuelRow) -> Option<&Fighter>,
    gone: &HashSet<i64>,
    lines: bool,
) -> WeekSide {
    let mut players: Vec<WeekScorer> = Vec::new();
    for row in days.iter().flat_map(|d| &d.rows).filter(|r| r.group != SeatGroup::Drop) {
        // A previewed free agent never scored for the team, and the player he'd drop is in his own spot.
        let Some(f) = of(row).filter(|f| !f.incoming && !f.outgoing) else { continue };
        let at = players.iter().position(|p| p.id == f.id).unwrap_or_else(|| {
            players.push(WeekScorer {
                id: f.id,
                name: f.name.clone(),
                team: f.team.clone(),
                nba_id: f.nba_id,
                counted: 0.0,
                games: 0,
                line: lines.then_some(StatLine::NONE),
                benched: 0.0,
                bench_games: 0,
                live: false,
                gone: gone.contains(&f.id),
            });
            players.len() - 1
        });
        // An active spot's game counts, even under a stale "out"; a bench or IR spot's never does.
        let (p, counts) = (&mut players[at], row.group == SeatGroup::Active);
        let Some(game) = &f.game else { continue };
        // A box score counts with no points on it too: a category league may have none.
        if let (true, Some(sum), Some(line)) = (counts, &mut p.line, &game.line) {
            sum.add(line, 1.0);
        }
        let Some(fpts) = f.fpts.filter(|_| !f.projected) else { continue };
        if counts {
            p.counted += fpts;
            p.games += 1;
            p.live |= game.status == GameStatus::Live;
        } else {
            p.benched += fpts;
            p.bench_games += 1;
        }
    }
    for p in &mut players {
        p.counted = round1(p.counted);
        p.benched = round1(p.benched);
    }
    let falling = |a: f64, b: f64| b.partial_cmp(&a).unwrap_or(Ordering::Equal);
    players.sort_by(|a, b| {
        falling(a.counted, b.counted).then(falling(a.benched, b.benched)).then_with(|| a.name.cmp(&b.name))
    });
    let total = |of: fn(&WeekScorer) -> f64| round1(players.iter().map(of).sum());
    let (counted, benched) = (total(|p| p.counted), total(|p| p.benched));
    WeekSide { players, counted, benched }
}
