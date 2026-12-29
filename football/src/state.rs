//! Every player's weeks ahead, priced from what the tables hold: what a question is answered from.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};

use crate::before::Before;
use crate::chance::{later_game, next_game, Standing};
use crate::coefficients::{Coefficients, RANKS};
use crate::facts::{tuesday, Facts, Game, WeekReport, FINAL};
use crate::history::{weeks, History, Seen, Side};
use crate::model::{defense, kicker, offense, with_espn, Day, Matchup, Said, Vacated};
use crate::stats::*;

/// A game that hasn't ended this long after its kickoff was called off, and nobody waits for it.
const CALLED_OFF: Duration = Duration::days(5);
/// The throws ESPN projects for one it takes to start, and for one it doesn't.
const A_STARTERS_THROWS: f64 = 10.0;
/// One less likely than this to play is out for all anybody knows: doubtful ones are.
const RULED_OUT: f64 = 0.1;

/// One of a player's games to come.
#[derive(Clone, Debug, PartialEq)]
pub struct Week {
    /// The Tuesday it is filed under.
    pub day: NaiveDate,
    /// What he does in it if he plays.
    pub line: Line,
    pub chance: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub name: String,
    pub position: Position,
    pub team: String,
    /// In order.
    pub weeks: Vec<Week>,
    /// Against a team like any other: what he is worth when he has no game left.
    pub usual: Line,
}

/// What the tables come to, before it has a version.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Built {
    pub season: i16,
    /// The Tuesday of the week that is on: the first with a game still to be played.
    pub as_of: NaiveDate,
    /// The Tuesdays of each team's games to come.
    pub nights: BTreeMap<String, Vec<NaiveDate>>,
    pub players: HashMap<i64, Player>,
}

#[derive(Clone, Debug)]
pub struct State {
    pub version: u64,
    pub built_at: NaiveDateTime,
    pub built: Built,
    pub coefficients: std::sync::Arc<Coefficients>,
}

/// One team's next games, from its side.
struct Ahead<'a> {
    week: i16,
    day: NaiveDate,
    opponent: &'a str,
    home: bool,
    game: &'a Game,
}

impl Ahead<'_> {
    fn line(&self) -> Option<(f64, f64)> {
        let sign = if self.home { 1.0 } else { -1.0 };
        self.game.spread.zip(self.game.total).map(|(spread, total)| (sign * spread, total))
    }
}

/// Everybody's weeks to come as of `now`. None: the tables hold no season yet.
pub fn build(facts: &Facts, now: DateTime<Utc>, c: &Coefficients) -> Option<Built> {
    let season = facts.games.iter().map(|g| g.season).max()?;
    let mut history = History::default();
    for ((season, week), facts) in &weeks(facts) {
        history.take(*season, *week, facts);
    }
    let mut tuesdays: BTreeMap<i16, NaiveDate> = BTreeMap::new();
    for g in facts.games.iter().filter(|g| g.season == season) {
        let day = tuesday(g.kickoff_at);
        tuesdays.entry(g.week).and_modify(|d| *d = day.min(*d)).or_insert(day);
    }
    let to_come = |g: &&Game| g.season == season && g.status != FINAL && g.kickoff_at + CALLED_OFF > now;
    let mut ahead: BTreeMap<&str, Vec<Ahead>> = BTreeMap::new();
    for game in facts.games.iter().filter(to_come) {
        for (team, opponent, home) in
            [(&game.home_team, &game.away_team, true), (&game.away_team, &game.home_team, false)]
        {
            let (week, day) = (game.week, tuesdays[&game.week]);
            ahead.entry(team).or_default().push(Ahead { week, day, opponent, home, game });
        }
    }
    ahead.values_mut().for_each(|games| games.sort_by_key(|g| (g.week, g.game.kickoff_at)));
    let this_week = ahead.values().filter_map(|games| games.first()).map(|g| g.week).min();
    // between seasons: from the Tuesday after the last week's
    let over = || *tuesdays.values().next_back().expect("it has games") + Duration::days(7);
    let reports = Reports::of(facts, season, this_week.unwrap_or(i16::MAX));
    let played: HashSet<i64> = facts
        .player_weeks
        .iter()
        .filter(|w| (w.season, Some(w.week)) == (season, this_week))
        .map(|w| w.player_id)
        .collect();

    let mut teams: BTreeMap<&str, Vec<His>> = BTreeMap::new();
    for player in &facts.players {
        let (Some(team), Some(position)) = (player.team.as_deref(), Position::of(&player.position)) else { continue };
        // The week's word on him is of a game his team has behind it, or of a week it has off.
        let over = ahead.get(team).and_then(|games| games.first()).is_some_and(|g| Some(g.week) != this_week);
        // One who played that game has shown what was in it, and all that counts is what ESPN says since.
        let shown = over && played.contains(&player.id);
        let report = reports.now.get(&player.id).copied().filter(|r| r.team == team && !shown);
        let mut before = Before::of(
            &history,
            (player.id, position),
            Some(player),
            (season, team),
            report,
            player.injury_status.as_deref(),
        );
        before.said.rank = reports.ranks.get(&(player.id, team)).copied().unwrap_or(RANKS);
        let practice = report.and_then(|r| r.practice.as_deref());
        let his = His { id: player.id, name: &player.name, before, practice, over: over && !shown };
        teams.entry(team).or_default().push(his);
    }
    let mut players = HashMap::new();
    let known = Known { reports, history, season, c };
    for (team, his) in &teams {
        let games = ahead.get(team).map_or(&[][..], Vec::as_slice);
        players.extend(known.price(team, his, games));
    }
    Some(Built {
        season,
        as_of: this_week.map_or_else(over, |week| tuesdays[&week]),
        nights: ahead.iter().map(|(team, games)| (team.to_string(), games.iter().map(|g| g.day).collect())).collect(),
        players,
    })
}

/// What is said of this season's players: this week, and of the weeks after it by ESPN.
struct Reports<'a> {
    now: HashMap<i64, &'a WeekReport>,
    /// His place on his team's newest depth chart.
    ranks: HashMap<(i64, &'a str), usize>,
    by_week: HashMap<(i64, i16), &'a WeekReport>,
}

impl<'a> Reports<'a> {
    fn of(facts: &'a Facts, season: i16, this_week: i16) -> Reports<'a> {
        let mut out = Reports { now: HashMap::new(), ranks: HashMap::new(), by_week: HashMap::new() };
        let mut newest: HashMap<(i64, &str), i16> = HashMap::new();
        for r in facts.week_reports.iter().filter(|r| r.season == season) {
            if r.week == this_week {
                out.now.insert(r.player_id, r);
            }
            if r.week >= this_week {
                out.by_week.insert((r.player_id, r.week), r);
            }
            let key = (r.player_id, r.team.as_str());
            if let Some(rank) = r.depth_rank {
                if newest.get(&key).is_none_or(|week| *week < r.week) {
                    newest.insert(key, r.week);
                    out.ranks.insert(key, (rank.max(1) as usize).min(RANKS));
                }
            }
        }
        out
    }

    /// ESPN's projection of him for a week; none where it expects nothing, which is no word on one who plays.
    fn espn(&self, id: i64, week: i16) -> Option<&'a Line> {
        self.by_week.get(&(id, week))?.espn_line.as_ref().filter(|line| !line.is_empty()).map(|line| &line.0)
    }
}

/// One of a team's players today.
struct His<'a> {
    id: i64,
    name: &'a str,
    before: Before,
    /// How he has practiced for the game that is said of him.
    practice: Option<&'a str>,
    /// What is said of him is of a game before his team's next.
    over: bool,
}

impl His<'_> {
    /// How many of his team's games lie between the one he is spoken of for and its `k`-th from now. The games he
    /// has been missing, all there is to go by when nothing is said, always run up to the next.
    fn since(&self, k: usize) -> usize {
        match self.before.standing {
            Standing::Fit | Standing::Back => k,
            _ => k + usize::from(self.over),
        }
    }
}

/// What everybody's prices are worked out from.
struct Known<'a> {
    reports: Reports<'a>,
    history: History,
    season: i16,
    c: &'a Coefficients,
}

impl Known<'_> {
    /// A team's players over its games to come.
    fn price(&self, team: &str, his: &[His], games: &[Ahead]) -> HashMap<i64, Player> {
        let mut players: HashMap<i64, Player> = his
            .iter()
            .map(|one| {
                let (name, team) = (one.name.to_string(), team.to_string());
                let usual = self.usual(&team, his, one);
                (one.id, Player { name, position: one.before.seen.position, team, weeks: Vec::new(), usual })
            })
            .collect();
        for (k, ahead) in games.iter().enumerate() {
            let side = self.history.side(team, ahead.opponent, self.season);
            let game = Matchup::of(ahead.home, ahead.game.indoors(), ahead.line(), &side, self.c);
            let starters = [Position::Qb, Position::K].map(|p| self.starts(his, p, k, ahead.week));
            let starts = |one: &His| starters.contains(&Some(one.id));
            // the chance of each, and what the ones who may not play leave
            let (mut gone, mut chances) = (Vacated::default(), Vec::with_capacity(his.len()));
            for one in his {
                let chance = self.plays(one, k, starts(one));
                let leaving = missing(&one.before, chance);
                gone = gone.plus(&leaving);
                chances.push((chance, leaving));
            }
            for (one, (chance, leaving)) in his.iter().zip(chances) {
                let mut said = Said { starter: starts(one), ..one.before.said };
                if k > 0 || one.over {
                    // this week's word says nothing of the ones after
                    (said.questionable, said.sat_out) = (false, false);
                }
                let mut line = self.line(&one.before.seen, &said, &gone.less(&leaving), &side, &game);
                if let (Some(espn), Some(role)) =
                    (self.reports.espn(one.id, ahead.week), self.c.role(one.before.seen.position))
                {
                    line = with_espn(line, espn, role);
                }
                let to = players.get_mut(&one.id).expect("he was put there above");
                to.weeks.push(Week { day: ahead.day, line, chance });
            }
        }
        players
    }

    /// Against a team like any other, everybody there.
    fn usual(&self, team: &str, his: &[His], one: &His) -> Line {
        let Before { seen, said, .. } = &one.before;
        let side = self.history.side(team, "", self.season);
        let game = Matchup::of(false, false, None, &side, self.c);
        let starter = self.starts(his, seen.position, 0, i16::MAX) == Some(one.id);
        self.line(seen, &Said { starter, ..*said }, &Vacated::default(), &side, &game)
    }

    fn line(&self, seen: &Seen, said: &Said, gone: &Vacated, side: &Side, game: &Matchup) -> Line {
        match (seen.position, self.c.role(seen.position)) {
            (Position::Dst, _) => defense(side, game, self.c),
            (_, Some(role)) => offense(seen, said, gone, &Day::of(side, game, self.c), role),
            _ => kicker(seen, side, game, self.c),
        }
    }

    /// The chance he plays his team's `k`-th game from now.
    fn plays(&self, one: &His, k: usize, starter: bool) -> f64 {
        let Before { seen, said, standing } = &one.before;
        let next = next_game(*standing, seen, said.rank, starter, one.practice, &self.c.chances);
        if seen.position == Position::Dst {
            return next;
        }
        let chance = later_game(*standing, next, one.since(k), &self.c.chances);
        // one who only comes in for another stays as rare when he is fit again
        if matches!(seen.position, Position::Qb | Position::K) && !starter {
            chance.min(self.c.chances.relief)
        } else {
            chance
        }
    }

    /// Who of a team's quarterbacks or kickers starts its `k`-th game from now: the one named, else the one
    /// ESPN projects to, else the highest on the depth chart who is likely to be there, else whoever has been playing.
    fn starts(&self, his: &[His], position: Position, k: usize, week: i16) -> Option<i64> {
        let named = |one: &His| self.reports.by_week.get(&(one.id, week)).is_some_and(|r| r.starter == Some(true));
        let expected = |one: &His| {
            let does = |line: &Line| match position {
                Position::Qb if line[PASS_ATT] >= A_STARTERS_THROWS => line[PASS_ATT],
                Position::K => line[PAT] + line[FG_0_39] + line[FG_40_49],
                _ => 0.0,
            };
            self.reports.espn(one.id, week).map_or(0.0, does)
        };
        his.iter()
            .filter(|one| one.before.seen.position == position)
            .map(|one| {
                let chance = self.plays(one, k, true);
                let there = chance >= 0.5;
                // a projection of one who is as good as ruled out is from before he was
                let expected = if chance < RULED_OUT { 0.0 } else { expected(one) };
                let Before { seen, said, .. } = &one.before;
                ((there && named(one), expected, there, RANKS - said.rank, seen.fast.games), one.id)
            })
            .max_by(|(a, _), (b, _)| a.partial_cmp(b).expect("no number is missing"))
            .map(|(_, id)| id)
    }
}

/// What he leaves to his teammates: nothing while nothing is said of him, for he is expected there.
fn missing(before: &Before, chance: f64) -> Vacated {
    match before.standing {
        Standing::Fit => Vacated::default(),
        _ => before.leaving(1.0 - chance),
    }
}
