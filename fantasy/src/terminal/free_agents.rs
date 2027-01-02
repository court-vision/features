//! `fa`: the free agents, by what each adds to the projected week. With a day, only those who play that
//! day, by what each adds to it.
//!
//! A row is weighed as the Week desk's market weighs one (`desk::pool`): the free agent started where he
//! helps most, and with the roster full, the player it costs least to lose given up for him. A day the
//! prompt or the command names that a pickup can be scheduled for is weighed from that day on, as `add`
//! in that day's folder would make it; any other from the first day an add made now counts.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use super::read::{health, refuse, who, DayTag, Read, WeekTag};
use crate::adds::MatchupAdds;
use crate::desk::market::{open_spots, FreeAgent, Gain, TeamGame, Turns, RANKED};
use crate::desk::pool::{best_of, Drops};
use crate::desk::view::{adds, schedulable};
use crate::pickup_timing::one_day_target;
use crate::week::grid::{round1, week_roster};
use crate::week::source::{listed_positions, DayKind, WeekDay};
use crate::week::terminal::{market_player, ShellPlayer, Who};
use crate::Refused;

/// `fa` with no count lists this many.
pub const DEFAULT: usize = 15;
/// The most it lists.
pub const MOST: usize = 50;

/// Which free agents, and how many.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(default)]
pub struct FreeAgentsAsk {
    /// The day he has to play, by index; none: anyone, by the week.
    pub day: Option<usize>,
    /// "C", "G", "PG/SF": any of the positions named.
    pub pos: Option<String>,
    pub n: Option<usize>,
    pub status: Option<Status>,
}

/// Only those on waivers, or only those free to add now.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "WaiverStatus")]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Waivers,
    Free,
}

/// The free agents, by what each adds.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "FreeAgentsRead")]
#[serde(rename_all = "camelCase")]
pub struct FreeAgents {
    pub week: WeekTag,
    /// The day they play, when the ask is a day's.
    pub day: Option<DayTag>,
    /// The first day an add made now counts, once that is no longer today.
    pub adds_from: Option<DayTag>,
    /// The gains are a pickup's made for `day`, not now.
    pub scheduled: bool,
    /// The active spots of `day` no game fills: a game there benches nobody.
    pub open: Option<usize>,
    /// Open roster spots: an add needs no drop.
    pub room: i64,
    /// The player every row gives up, when they all give up the same one.
    pub drop: Option<Who>,
    pub adds: Option<MatchupAdds>,
    /// How many fit the ask; `rows` are the best of them.
    pub found: usize,
    pub rows: Vec<Row>,
}

/// A free agent, and what he adds.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "FreeAgentRow")]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub player: ShellPlayer,
    /// Who he plays on `day`: "@LAL".
    pub opp: Option<String>,
    /// What he adds to `day`, and to the week.
    pub day: Option<f64>,
    pub week: f64,
    /// Points a game: over `day` or the games left where the engine prices him, else his recent average.
    pub worth: f64,
    pub season: f64,
    /// The days left he plays, by index.
    pub plays: Vec<usize>,
    pub health: Option<&'static str>,
    pub waivers: bool,
    /// Who is given up for him, when the rows don't all give up the same player.
    pub drop: Option<Who>,
}

pub(super) fn free_agents(read: &Read, pool: &[FreeAgent], ask: &FreeAgentsAsk) -> Result<FreeAgents, Refused> {
    let desk = read.desk;
    let days = &desk.source.days;
    let first_open = days.iter().position(|d| d.kind != DayKind::Past);
    let day = match ask.day {
        None if first_open.is_none() || desk.adds_from.is_some_and(|d| d >= days.len()) => {
            return Err(refuse("no day of this week is left for an add to count"));
        }
        None => None,
        Some(d) => Some(open_day(read, d, one_day_target(days.len(), first_open, d, desk.adds_from))?),
    };
    let fits = positions(desk.source.sport, ask.pos.as_deref())?;
    let from = day.filter(|&d| schedulable(desk, d));
    let counts_from = from.or(desk.adds_from).or(first_open);

    let grid = desk.base();
    let base = grid.finish();
    let drops = Drops::of(desk);
    let room = desk.room();
    let tried = drops.tried(room);
    let gain = |fa: &FreeAgent| {
        let gains = tried.iter().map(|&drop| Gain::of(&base, &desk.finish_with(&[desk.coming(fa, drop, from)]), drop));
        best_of(gains, day)
    };
    // In a sport whose players take turns, his days are those he is expected to play, not his team's
    let plays =
        |fa: &FreeAgent, turns: Option<&Turns>, d: usize| fa.game_days.contains(&d) && turns.is_none_or(|t| t.plays(d));
    let turns_of = |fa: &FreeAgent| Turns::of(&desk.coming(fa, None, from).player);
    let mut weighed: Vec<(&FreeAgent, Gain)> = pool
        .iter()
        .take(RANKED)
        .filter(|fa| day.is_none_or(|d| plays(fa, turns_of(fa).as_ref(), d)))
        .filter(|fa| fits.is_empty() || fa.valid_positions.iter().any(|p| fits.contains(&p.as_str())))
        .filter(|fa| ask.status.is_none_or(|s| (s == Status::Waivers) == on_waivers(fa)))
        .filter_map(|fa| Some((fa, gain(fa)?)))
        .collect();
    weighed.sort_by(|a, b| Gain::best_first(&a.1, &b.1, day));
    let found = weighed.len();
    weighed.truncate(ask.n.unwrap_or(DEFAULT).min(MOST));

    let roster = week_roster(&desk.source);
    let named = |id: Option<i64>| {
        let p = roster.iter().find(|p| Some(p.id) == id)?;
        Some(who(&p.name, p.nba_id, p.id))
    };
    let first = weighed.first().and_then(|(_, g)| g.drop);
    let same = weighed.iter().all(|(_, g)| g.drop == first);
    let rows = weighed.iter().map(|(fa, g)| {
        let him = desk.coming(fa, None, from).player;
        let turns = Turns::of(&him);
        let reached = |d: &usize| counts_from.is_none_or(|f| *d >= f) && plays(fa, turns.as_ref(), *d);
        Row {
            player: market_player(desk.source.sport, fa),
            opp: day.and_then(|d| opponent(desk.facts.schedules.get(&fa.team)?, days.get(d)?, desk.source.sport)),
            day: day.map(|d| g.by_day.get(d).copied().unwrap_or(0.0)),
            week: g.week,
            worth: round1(fa.worth_to(&him, turns.as_ref(), day, counts_from).value),
            season: fa.avg_points_season,
            plays: fa.game_days.iter().copied().filter(reached).collect(),
            health: health(fa.injury_status.as_deref()),
            waivers: on_waivers(fa),
            drop: if same { None } else { named(g.drop) },
        }
    });
    Ok(FreeAgents {
        week: read.week(),
        day: day.and_then(|d| read.day(d)),
        adds_from: desk.adds_from.and_then(|d| read.day(d)),
        scheduled: from.is_some(),
        open: day.and_then(|d| open_spots(&grid).get(d).map(Vec::len)),
        room,
        drop: if same { named(first) } else { None },
        adds: adds(desk, None),
        found,
        rows: rows.collect(),
    })
}

/// The day asked for, when an add can still reach it: a day already played, or one an add made now
/// comes too late for, is refused rather than answered with another day's list.
fn open_day(read: &Read, asked: usize, target: Option<usize>) -> Result<usize, Refused> {
    let label = |d: usize| read.day(d).map_or_else(String::new, |t| t.label);
    match target {
        Some(d) if d == asked => Ok(d),
        _ if read.source().days.get(asked).is_some_and(|d| d.kind == DayKind::Past) => {
            Err(refuse(format!("{} is already played", label(asked))))
        }
        Some(d) => Err(refuse(format!("too late for {}: an add made now counts from {}", label(asked), label(d)))),
        None => Err(refuse(format!("too late for {}: no day of this week is left for an add", label(asked)))),
    }
}

/// The base positions a filter names: in basketball "G" is PG and SG, "F" SF and PF; in baseball "OF" and
/// "P" are the outfield and the pitchers. Empty: anyone.
fn positions(sport: Sport, asked: Option<&str>) -> Result<Vec<&'static str>, Refused> {
    let known = sport.slots().positions();
    let mut out: Vec<&'static str> = Vec::new();
    for word in asked.unwrap_or("").split([',', ' ']).flat_map(|w| listed_positions(sport, w)).filter(|w| !w.is_empty())
    {
        match (sport, word.to_uppercase().as_str()) {
            (Sport::Nba, "G") => out.extend(["PG", "SG"]),
            (Sport::Nba, "F") => out.extend(["SF", "PF"]),
            (Sport::Mlb, "OF") => out.extend(["LF", "CF", "RF"]),
            (Sport::Mlb, "P") => out.extend(["SP", "RP"]),
            (_, one) => match known.iter().find(|p| *p == one) {
                Some(p) => out.push(p),
                None => {
                    let shorthands = match sport {
                        Sport::Nba => ", G or F",
                        Sport::Nfl => "",
                        Sport::Mlb => ", OF or P",
                    };
                    return Err(refuse(format!("no position {word}: {}{shorthands}", known.join(", "))));
                }
            },
        }
    }
    Ok(out)
}

fn on_waivers(fa: &FreeAgent) -> bool {
    fa.acquisition_status.as_deref() == Some("waivers")
}

fn opponent(games: &[TeamGame], day: &WeekDay, sport: Sport) -> Option<String> {
    let g = games.iter().rev().find(|g| g.is_on(day, sport))?;
    Some(if g.home { g.opponent.clone() } else { format!("@{}", g.opponent) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_filter_takes_the_shorthands() {
        let positions = |asked| positions(Sport::Nba, asked);
        assert_eq!(positions(None).unwrap(), Vec::<&str>::new());
        assert_eq!(positions(Some("c")).unwrap(), ["C"]);
        assert_eq!(positions(Some("G,PF")).unwrap(), ["PG", "SG", "PF"]);
        assert_eq!(positions(Some("pf/c")).unwrap(), ["PF", "C"]);
        assert_eq!(positions(Some("UT")).unwrap_err().message, "no position UT: PG, SG, SF, PF, C, G or F");
    }

    #[test]
    fn a_football_filter_takes_footballs_positions() {
        let baseball = |asked| super::positions(Sport::Mlb, Some(asked));
        assert_eq!(baseball("OF, c").unwrap(), ["LF", "CF", "RF", "C"]);
        assert!(baseball("G").unwrap_err().message.ends_with(", OF or P"));
        let positions = |asked| positions(Sport::Nfl, asked);
        assert_eq!(positions(Some("rb/wr")).unwrap(), ["RB", "WR"]);
        assert_eq!(positions(Some("te d/st")).unwrap(), ["TE", "D/ST"]);
        let refused = positions(Some("G")).unwrap_err().message;
        assert!(refused.starts_with("no position G: QB, RB, WR, TE, K, ") && refused.ends_with(", D/ST"), "{refused}");
    }
}
