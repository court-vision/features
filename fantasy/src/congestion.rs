//! Slot congestion: what a candidate costs a roster on the nights it can't start everyone he plays
//! alongside (the backend's `services/draft_congestion.py`, ported for step 5a of the "Facts in
//! Python, processing in Rust" plan).
//!
//! A player's season value counts his games as if every one started. This term charges back the
//! ones that would not.
//!
//! 1. **The calendar**: the fantasy weeks the league scores, each lineup day the teams that play.
//! 2. **The lineup, per day**: the roster players whose team plays are matched against the league's
//!    starting seats (bench and IR left out), eligibility from ESPN's own lineup slots. Players are
//!    seated best first, each whenever a chain of re-seatings still makes room: with the weights on
//!    one side the seatable sets are a transversal matroid, where that greedy is exact. Whoever is
//!    left over rides the bench.
//! 3. **The term**: follow the re-seatings a candidate's arrival could set off. If a chain reaches an
//!    empty seat he starts and nobody sits. Otherwise the players along it are those whose absence
//!    would seat him, and the worst of them and him sits. The term is minus what that benched
//!    player-game is worth, summed over the nights his team plays and scaled to the season.
//! 4. **Never positive**: a night costs nothing or one benched player-game.
//!
//! A benched game is charged at the share of his team's games the benched player is expected to
//! play, times the average share of the players whose absence would seat him. Missing data never
//! costs on its own account: no team, no known slots or no weeks each give a reason, not a number.

use std::collections::{BTreeMap, BTreeSet};

use engine::pyfloat;
use sport::Sport;

use crate::boards::Week;
use crate::round;
use crate::seat::{is_starting, seat};
use crate::week::source::admits;

const VALUE_DECIMALS: usize = 1;
/// What a sample is scaled to when the calendar can't say how long the season is.
pub const DEFAULT_SEASON_WEEKS: i64 = 24;
/// Roster players on one team before it is called a stack.
const STACK_MIN: usize = 2;

pub const NO_SLOTS: &str = "no lineup slots known";
pub const NO_SCHEDULE: &str = "no schedule sampled";
pub const NO_TEAM: &str = "no team on file";
pub const TAKES_TURNS: &str = "pitchers take turns in the lineup, so he benches nobody";

/// What the matching knows about one player.
#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub id: i64,
    /// Per game, floored at zero by the caller.
    pub value: f64,
    /// None plays no game of the calendar.
    pub team: Option<String>,
    /// The ESPN lineup slots he can start in; None when they aren't known.
    pub slots: Option<BTreeSet<String>>,
    /// His ESPN primary position, the stand-in when slots aren't known.
    pub position: Option<String>,
    /// The share of his team's games he is expected to play.
    pub share: f64,
}

/// Roster players who share one team's schedule.
#[derive(Clone, Debug, PartialEq)]
pub struct Stack {
    pub team: String,
    pub count: usize,
    /// Best first.
    pub player_ids: Vec<i64>,
}

/// One candidate's congestion, and the facts a detail line needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Penalty {
    /// Season scale, never positive; exactly 0 when nothing is benched.
    pub value: f64,
    /// Benched value his arrival adds per week measured.
    pub per_week: f64,
    /// Days of the calendar his team plays.
    pub games: usize,
    /// Roster players already on his team.
    pub stack: usize,
    pub team: Option<String>,
    pub weeks: usize,
    /// Set when he was not measured; `value` is then 0.
    pub reason: Option<&'static str>,
}

/// One calendar day as the roster plays it.
#[derive(Clone, Debug, PartialEq)]
struct Night {
    /// The teams with a game, sorted.
    teams: Vec<String>,
    /// The roster players whose team plays (indices into the model's roster).
    players: Vec<usize>,
    /// Per player of the night, the seats he can fill.
    seats: Vec<Vec<usize>>,
    /// Per seat, the night's player who starts in it.
    owner: Vec<Option<usize>>,
    /// What the roster alone leaves on the bench.
    benched: f64,
}

/// One roster's lineup pressure over the calendar it was measured on.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// Whose slots and positions the seats and the players are named by.
    pub sport: Sport,
    /// The starting seats, one per instance: three UT seats are three entries.
    pub slots: Vec<String>,
    /// The roster players in the matching (a team on file).
    pub roster: Vec<Player>,
    /// The roster players left out of it.
    pub no_team: Vec<i64>,
    /// The numbers of the weeks measured.
    pub sample_weeks: Vec<i64>,
    pub season_weeks: i64,
    /// The roster's benched value over the weeks measured, unscaled.
    pub benched_sample: f64,
    pub stacks: Vec<Stack>,
    nights: Vec<Night>,
}

/// The order the matching seats players in: best first, ties on id (values are numbers: the board
/// refuses a request with one that is not).
fn before(a: &Player, b: &Player) -> std::cmp::Ordering {
    b.value.partial_cmp(&a.value).unwrap_or(std::cmp::Ordering::Equal).then(a.id.cmp(&b.id))
}

/// The league's starting slots as seats: `("UT", 3)` is three. Bench and IR hold no starter.
pub fn active_slots(roster_slots: &[(String, i64)]) -> Vec<String> {
    let mut out = Vec::new();
    for (slot, count) in roster_slots {
        let name = slot.trim();
        if !is_starting(name) {
            continue;
        }
        for _ in 0..(*count).clamp(0, 64) {
            out.push(name.to_string());
        }
    }
    out
}

/// Which of the seats' slot names this player can start in. ESPN's lineup slots decide when known
/// (none in common: he starts nowhere in this league); else his primary position picks the slots
/// that admit it; else every slot.
fn eligible_slots(sport: Sport, player: &Player, active: &[String]) -> BTreeSet<String> {
    let names: BTreeSet<&String> = active.iter().collect();
    match (&player.slots, player.position.as_deref().filter(|p| !p.is_empty())) {
        (Some(slots), _) => names.into_iter().filter(|n| slots.contains(*n)).cloned().collect(),
        (None, Some(position)) => names.into_iter().filter(|n| admits(sport, n, position)).cloned().collect(),
        (None, None) => names.into_iter().cloned().collect(),
    }
}

/// The seats (indices into `slots`) a player can fill, by slot name.
fn seat_indices(sport: Sport, player: &Player, slots: &[String]) -> Vec<usize> {
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, name) in slots.iter().enumerate() {
        by_name.entry(name.as_str()).or_default().push(index);
    }
    eligible_slots(sport, player, slots)
        .iter()
        .flat_map(|name| by_name.get(name.as_str()).cloned().unwrap_or_default())
        .collect()
}

/// The lineup that starts the most value: each player's seats, and who holds each seat.
fn lineup(sport: Sport, players: &[&Player], slots: &[String]) -> (Vec<Vec<usize>>, Vec<Option<usize>>) {
    let seats: Vec<Vec<usize>> = players.iter().map(|p| seat_indices(sport, p, slots)).collect();
    let mut owner: Vec<Option<usize>> = vec![None; slots.len()];
    let mut order: Vec<usize> = (0..players.len()).collect();
    order.sort_by(|a, b| before(players[*a], players[*b]));
    for i in order {
        if !seats[i].is_empty() {
            seat(i, &seats, &mut owner, &mut vec![false; slots.len()]);
        }
    }
    (seats, owner)
}

/// The starters reachable by re-seating from `from` (indices into the night's players), or None
/// when a chain ends at an empty seat.
fn blockers(owner: &[Option<usize>], seats: &[Vec<usize>], from: &[usize]) -> Option<Vec<usize>> {
    let mut seen = vec![false; owner.len()];
    let mut found: Vec<usize> = Vec::new();
    let mut queue: Vec<usize> = from.to_vec();
    while let Some(s) = queue.pop() {
        if seen[s] {
            continue;
        }
        seen[s] = true;
        let holder = owner[s]?;
        if !found.contains(&holder) {
            found.push(holder);
            queue.extend(&seats[holder]);
        }
    }
    Some(found)
}

fn night_of(sport: Sport, teams: &[String], roster: &[Player], slots: &[String]) -> Night {
    let players: Vec<usize> = roster
        .iter()
        .enumerate()
        .filter(|(_, p)| p.team.as_ref().is_some_and(|t| teams.binary_search(t).is_ok()))
        .map(|(i, _)| i)
        .collect();
    let on: Vec<&Player> = players.iter().map(|i| &roster[*i]).collect();
    let (seats, owner) = lineup(sport, &on, slots);
    let mut benched = 0.0;
    for (i, player) in on.iter().enumerate() {
        if owner.contains(&Some(i)) {
            continue;
        }
        let ahead = blockers(&owner, &seats, &seats[i]).unwrap_or_default();
        let thinning =
            if ahead.is_empty() { 1.0 } else { pyfloat::sum(ahead.iter().map(|j| on[*j].share)) / ahead.len() as f64 };
        benched += player.value * player.share * thinning;
    }
    Night { teams: teams.to_vec(), players, seats, owner, benched }
}

/// Measure one roster once; `penalty` then answers for any candidate. `weeks` are the weeks the
/// league scores, each day's teams sorted.
pub(crate) fn build(
    sport: Sport,
    roster: &[Player],
    roster_slots: &[(String, i64)],
    weeks: &[&Week],
    season_weeks: i64,
) -> Model {
    let slots = active_slots(roster_slots);
    let with_team: Vec<Player> =
        roster.iter().filter(|p| p.team.as_ref().is_some_and(|t| !t.is_empty())).cloned().collect();
    let no_team: Vec<i64> =
        roster.iter().filter(|p| !p.team.as_ref().is_some_and(|t| !t.is_empty())).map(|p| p.id).collect();
    let nights: Vec<Night> = if slots.is_empty() {
        Vec::new()
    } else {
        weeks.iter().flat_map(|w| w.days.iter()).map(|teams| night_of(sport, teams, &with_team, &slots)).collect()
    };
    let benched_sample = pyfloat::sum(nights.iter().map(|n| n.benched));

    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for p in &with_team {
        *counts.entry(p.team.as_deref().expect("a team on file")).or_insert(0) += 1;
    }
    let mut teams: Vec<(&str, usize)> = counts.into_iter().filter(|(_, n)| *n >= STACK_MIN).collect();
    teams.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let stacks = teams
        .into_iter()
        .map(|(team, count)| {
            let mut on: Vec<&Player> = with_team.iter().filter(|p| p.team.as_deref() == Some(team)).collect();
            on.sort_by(|a, b| before(a, b));
            Stack { team: team.to_string(), count, player_ids: on.iter().map(|p| p.id).collect() }
        })
        .collect();
    Model {
        sport,
        slots,
        roster: with_team,
        no_team,
        sample_weeks: weeks.iter().map(|w| w.number).collect(),
        season_weeks: if season_weeks > 0 { season_weeks } else { DEFAULT_SEASON_WEEKS },
        benched_sample,
        stacks,
        nights,
    }
}

impl Penalty {
    /// Of one who isn't measured, for a reason.
    fn unmeasured(reason: &'static str) -> Penalty {
        Penalty { value: 0.0, per_week: 0.0, games: 0, stack: 0, team: None, weeks: 0, reason: Some(reason) }
    }

    /// Of a kind of player who doesn't play whenever his team does (`Sport::plays_daily`).
    pub(crate) fn takes_turns() -> Penalty {
        Penalty::unmeasured(TAKES_TURNS)
    }
}

impl Model {
    /// Whether there is anything to measure: seats to fill and nights to fill them.
    pub fn active(&self) -> bool {
        !self.slots.is_empty() && !self.sample_weeks.is_empty()
    }

    fn scale(&self) -> f64 {
        if self.sample_weeks.is_empty() {
            0.0
        } else {
            self.season_weeks as f64 / self.sample_weeks.len() as f64
        }
    }

    pub fn benched_per_week(&self) -> f64 {
        if self.sample_weeks.is_empty() {
            return 0.0;
        }
        round(self.benched_sample / self.sample_weeks.len() as f64, VALUE_DECIMALS)
    }

    pub fn benched_season(&self) -> f64 {
        round(self.benched_sample * self.scale(), VALUE_DECIMALS)
    }

    /// The value of the player-game a candidate's arrival benches on one night, thinned by
    /// availability.
    fn cost(&self, night: &Night, seats: &[usize], candidate: &Player) -> f64 {
        let Some(reached) = blockers(&night.owner, &night.seats, seats) else {
            return 0.0;
        };
        if reached.is_empty() {
            // he can start nowhere in this league: every game of his sits
            return candidate.value * candidate.share;
        }
        let ahead: Vec<&Player> = reached.iter().map(|i| &self.roster[night.players[*i]]).collect();
        // the one the greedy reaches last sits: lowest value, then highest id
        let worst = ahead.iter().copied().max_by(|a, b| before(a, b)).expect("a blocker");
        let shares = pyfloat::sum(ahead.iter().map(|p| p.share));
        let count = ahead.len() as f64;
        if before(candidate, worst) == std::cmp::Ordering::Greater {
            return candidate.value * candidate.share * (shares / count);
        }
        // he takes the seat and `worst` sits behind the rest of the chain, him included
        worst.value * worst.share * ((shares - worst.share + candidate.share) / count)
    }

    /// What adding this candidate would bench, as a term that is never positive. He is taken not to
    /// be on the roster already.
    pub fn penalty(&self, candidate: &Player) -> Penalty {
        let weeks = self.sample_weeks.len();
        let team = candidate.team.clone().filter(|t| !t.is_empty());
        let stack = match &team {
            Some(t) => self.roster.iter().filter(|p| p.team.as_ref() == Some(t)).count(),
            None => 0,
        };
        if self.slots.is_empty() {
            return Penalty { stack, team, weeks, ..Penalty::unmeasured(NO_SLOTS) };
        }
        if weeks == 0 {
            return Penalty { stack, team, ..Penalty::unmeasured(NO_SCHEDULE) };
        }
        let Some(team) = team else {
            return Penalty { weeks, ..Penalty::unmeasured(NO_TEAM) };
        };
        // only the nights his team plays can change: on every other the lineup is the roster's own
        let seats = seat_indices(self.sport, candidate, &self.slots);
        let mut games = 0;
        let mut delta = 0.0;
        for night in &self.nights {
            if night.teams.binary_search(&team).is_err() {
                continue;
            }
            games += 1;
            delta += self.cost(night, &seats, candidate);
        }
        let value = -round(delta * self.scale(), VALUE_DECIMALS);
        Penalty {
            value: if value == 0.0 { 0.0 } else { value },
            per_week: round(delta / weeks as f64, VALUE_DECIMALS),
            games,
            stack,
            team: Some(team),
            weeks,
            reason: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn player(id: i64, value: f64, team: &str, slots: &[&str]) -> Player {
        Player {
            id,
            value,
            team: (!team.is_empty()).then(|| team.to_string()),
            slots: (!slots.is_empty()).then(|| slots.iter().map(|s| s.to_string()).collect()),
            position: None,
            share: 1.0,
        }
    }

    fn week(number: i64, days: &[&[&str]]) -> Week {
        Week {
            number,
            start: NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
            days: days.iter().map(|d| d.iter().map(|t| t.to_string()).collect()).collect(),
        }
    }

    fn slots(pairs: &[(&str, i64)]) -> Vec<(String, i64)> {
        pairs.iter().map(|(s, n)| (s.to_string(), *n)).collect()
    }

    #[test]
    fn seats_are_the_starting_slots() {
        let s = active_slots(&slots(&[("C", 1), ("UT", 2), ("BE", 3), ("IR", 1), ("G", 0)]));
        assert_eq!(s, vec!["C", "UT", "UT"]);
    }

    #[test]
    fn a_second_centre_sits_when_there_is_one_seat() {
        let roster = [player(1, 40.0, "AAA", &["C"])];
        let w = week(1, &[&["AAA", "BBB"], &["BBB"], &["AAA"]]);
        let model = build(Sport::Nba, &roster, &slots(&[("C", 1)]), &[&w], 10);
        assert!(model.active());
        assert_eq!(model.benched_sample, 0.0);
        // a worse centre on the same team sits both nights: 2 x 30, scaled 10 weeks over 1
        let pen = model.penalty(&player(2, 30.0, "AAA", &["C"]));
        assert_eq!((pen.value, pen.per_week, pen.games, pen.stack), (-600.0, 60.0, 2, 1));
        // a better one takes the seat and benches the 40
        assert_eq!(model.penalty(&player(3, 50.0, "AAA", &["C"])).value, -800.0);
        // one who plays on the other nights benches nobody on BBB's own night, and sits on the shared one
        assert_eq!(model.penalty(&player(4, 30.0, "BBB", &["C"])).value, -300.0);
        // a guard starts nowhere in a league of one centre seat: every game of his sits
        assert_eq!(model.penalty(&player(5, 20.0, "BBB", &["PG"])).value, -400.0);
    }

    #[test]
    fn a_chain_of_reseatings_finds_the_empty_seat() {
        let roster = [player(1, 40.0, "AAA", &["C", "UT"]), player(2, 35.0, "AAA", &["PG", "UT"])];
        let w = week(1, &[&["AAA"]]);
        let model = build(Sport::Nba, &roster, &slots(&[("PG", 1), ("C", 1), ("UT", 1)]), &[&w], 1);
        // a UT-only player fits: whoever holds UT moves to his own position's seat
        assert_eq!(model.penalty(&player(3, 10.0, "AAA", &["UT"])).value, 0.0);
        // a second centre fits too (C or UT), a third player at both spots would not
        assert_eq!(model.penalty(&player(4, 10.0, "AAA", &["C", "UT"])).value, 0.0);
    }

    #[test]
    fn a_player_with_no_slots_on_file_starts_where_his_position_does() {
        let at = |id, position: &str| Player { position: Some(position.into()), ..player(id, 10.0, "AAA", &[]) };
        let w = week(1, &[&["AAA"]]);
        let seats = |sport, slots: &[&str], position| {
            let names: Vec<String> = slots.iter().map(|s| s.to_string()).collect();
            seat_indices(sport, &at(1, position), &names)
        };
        assert_eq!(seats(Sport::Nba, &["PG", "SG/SF", "F", "UT"], "SF"), [2, 1, 3]);
        assert_eq!(seats(Sport::Nfl, &["QB", "RB", "FLEX", "D/ST"], "RB"), [2, 1]);
        // A second kicker sits, a second back takes the FLEX.
        let roster = [at(1, "K"), at(2, "RB")];
        let model = build(Sport::Nfl, &roster, &slots(&[("RB", 1), ("FLEX", 1), ("K", 1)]), &[&w], 1);
        assert_eq!((model.penalty(&at(3, "K")).value, model.penalty(&at(4, "RB")).value), (-10.0, 0.0));
    }

    #[test]
    fn missing_data_reads_a_reason() {
        let w = week(1, &[&["AAA"]]);
        let roster = [player(1, 40.0, "AAA", &["C"]), player(2, 30.0, "", &["C"])];
        let no_slots = build(Sport::Nba, &roster, &[], &[&w], 24);
        assert_eq!(no_slots.penalty(&player(3, 1.0, "AAA", &[])).reason, Some(NO_SLOTS));
        assert_eq!(no_slots.no_team, vec![2]);
        let no_weeks = build(Sport::Nba, &roster, &slots(&[("C", 1)]), &[], 0);
        assert_eq!(no_weeks.penalty(&player(3, 1.0, "AAA", &[])).reason, Some(NO_SCHEDULE));
        assert_eq!(no_weeks.season_weeks, DEFAULT_SEASON_WEEKS);
        let model = build(Sport::Nba, &roster, &slots(&[("C", 1)]), &[&w], 24);
        assert_eq!(model.penalty(&player(3, 1.0, "", &[])).reason, Some(NO_TEAM));
    }

    #[test]
    fn stacks_name_shared_teams_best_first() {
        let roster =
            [player(1, 10.0, "AAA", &["UT"]), player(2, 30.0, "AAA", &["UT"]), player(3, 20.0, "BBB", &["UT"])];
        let w = week(1, &[&["AAA"]]);
        let model = build(Sport::Nba, &roster, &slots(&[("UT", 3)]), &[&w], 1);
        assert_eq!(model.stacks, vec![Stack { team: "AAA".into(), count: 2, player_ids: vec![2, 1] }]);
    }
}
