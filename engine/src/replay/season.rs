//! A past season as facts, and any morning of it as the engine would have read it.
//!
//! A live morning reads tables that hold what is true now. A morning long past has to be put
//! together from what was already known then, and `Season::morning` is the one place that decides
//! what that is:
//!
//! - *box scores*: the games before the morning;
//! - *who was out or doubtful*: the NBA's injury report of 5:30 PM ET, the evening before for a
//!   morning (`At::Morning`), the day's own for the hour the lineups lock (`At::Evening`). A game
//!   that is over is settled by its box score, as the live verdicts are: listed and without a line,
//!   he was out;
//! - *whose player he is*: the team he was last seen with, in a box score or on a report. The
//!   season's first two weeks also know the teams of the players who came in during them
//!   (`OPENING_DAYS`), which the opening rosters said and no box score yet could;
//! - *the preseason projection*: the engine's own (`preseason`), from the three seasons before.
//!
//! What a live morning has beyond that and a past one does not: ESPN's half of the preseason
//! projection (so no rookie is projected before his first game), ESPN's word on an injury and its
//! return dates, and the notes, by hand and the analyst's. The schedule is the one that was played.
//! A replayed season is therefore a little worse informed than the live one, the same way for
//! every idea run on it.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Duration, NaiveDate};

use crate::load::{standing_statuses, StatusTable};
use crate::model::{Availability, BoxLine, Prior};
use crate::snapshot::Inputs;

/// The days from opening night in which a player who has not played yet is on the team he first plays for.
pub const OPENING_DAYS: i64 = 14;
/// A verdict older than this says nothing about today (`load`'s own rule).
const VERDICT_FRESH_DAYS: i64 = 2;
const OUT: &str = "out";
const AVAILABLE: &str = "available";

/// When in the day a morning is priced: what the newest injury report it knows is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// As the morning's build: the report of the evening before.
    Morning,
    /// As lineups lock: the day's own report.
    Evening,
}

impl At {
    fn newest_report(self, as_of: NaiveDate) -> NaiveDate {
        match self {
            At::Morning => as_of - Duration::days(1),
            At::Evening => as_of,
        }
    }
}

/// One player's line on an injury report.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    /// The day the report came out.
    pub report_day: NaiveDate,
    pub player_id: i64,
    pub game_date: NaiveDate,
    pub team: String,
    /// `out`, `doubtful`, `questionable`, `probable` or `available`.
    pub status: String,
}

/// A regular-season game: its day and its two teams.
pub type Played = (NaiveDate, String, String);

/// A season's facts, whole. `Season::new` puts them in the order the reads need.
#[derive(Clone, Debug, Default)]
pub struct Season {
    pub label: String,
    /// Every regular-season line, by day, game and player.
    pub lines: Vec<BoxLine>,
    pub games: Vec<Played>,
    pub priors: HashMap<i64, Prior>,
    pub prior_source: Option<String>,
    pub ages: HashMap<i64, f64>,
    pub positions: HashMap<i64, String>,
    /// Every line of the season's reports, oldest report first.
    pub listed: Vec<Listed>,
    /// Player -> every time a report or a box score named his team, in order.
    seen: BTreeMap<i64, Vec<Seen>>,
}

/// A player's team as a report or a box score had it. A day's report comes before its games.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Seen {
    day: NaiveDate,
    in_a_game: bool,
    team: String,
}

impl Season {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        label: String,
        mut lines: Vec<BoxLine>,
        mut games: Vec<Played>,
        priors: HashMap<i64, Prior>,
        prior_source: Option<String>,
        ages: HashMap<i64, f64>,
        positions: HashMap<i64, String>,
        mut listed: Vec<Listed>,
    ) -> Season {
        lines.sort_by(|a, b| (a.game_date, &a.game_id, a.player_id).cmp(&(b.game_date, &b.game_id, b.player_id)));
        games.sort();
        listed.sort_by_key(|l| (l.report_day, l.player_id, l.game_date));
        let mut seen: BTreeMap<i64, Vec<Seen>> = BTreeMap::new();
        for l in &lines {
            let game = Seen { day: l.game_date, in_a_game: true, team: l.team.clone() };
            seen.entry(l.player_id).or_default().push(game);
        }
        for l in &listed {
            let report = Seen { day: l.report_day, in_a_game: false, team: l.team.clone() };
            seen.entry(l.player_id).or_default().push(report);
        }
        seen.values_mut().for_each(|times| times.sort());
        Season { label, lines, games, priors, prior_source, ages, positions, listed, seen }
    }

    pub fn first_day(&self) -> Option<NaiveDate> {
        self.games.first().map(|g| g.0)
    }

    pub fn last_day(&self) -> Option<NaiveDate> {
        self.games.last().map(|g| g.0)
    }

    /// The lines before `day`.
    fn lines_before(&self, day: NaiveDate) -> &[BoxLine] {
        &self.lines[..self.lines.partition_point(|l| l.game_date < day)]
    }

    /// The team a player was on when the morning was priced; `None` when nothing had said yet.
    pub fn team_on(&self, player_id: i64, as_of: NaiveDate, at: At) -> Option<&str> {
        let times = self.seen.get(&player_id)?;
        let report = at.newest_report(as_of);
        let known = times.iter().rev().find(|s| if s.in_a_game { s.day < as_of } else { s.day <= report });
        let opened = self.first_day()? + Duration::days(OPENING_DAYS);
        let opening = times.first().filter(|s| as_of < opened && s.day < opened);
        known.or(opening).map(|s| s.team.as_str())
    }

    /// What was known by the morning of each player's games from two days before it on: the day,
    /// and the verdict. By player, then day.
    fn verdicts(&self, as_of: NaiveDate, at: At) -> Vec<(i64, NaiveDate, String)> {
        let fresh = as_of - Duration::days(VERDICT_FRESH_DAYS);
        let known = at.newest_report(as_of);
        let played: HashSet<(i64, NaiveDate)> = self
            .lines_before(as_of)
            .iter()
            .rev()
            .take_while(|l| l.game_date >= fresh)
            .map(|l| (l.player_id, l.game_date))
            .collect();
        let mut newest: BTreeMap<(i64, NaiveDate), &str> = BTreeMap::new();
        let from = self.listed.partition_point(|l| l.report_day < fresh - Duration::days(1));
        for l in self.listed[from..].iter().take_while(|l| l.report_day <= known) {
            if l.game_date >= fresh {
                newest.insert((l.player_id, l.game_date), &l.status);
            }
        }
        // a game that is over: he played it, or whoever was listed for it did not
        for ((player, day), verdict) in &mut newest {
            if *day < as_of && *verdict != AVAILABLE {
                *verdict = if played.contains(&(*player, *day)) { AVAILABLE } else { OUT };
            }
        }
        for (player, day) in played {
            newest.insert((player, day), AVAILABLE);
        }
        newest.into_iter().map(|((player, day), verdict)| (player, day, verdict.to_string())).collect()
    }

    /// Everything the morning's build reads, as it stood then. `chances`: the chance behind each
    /// status.
    pub fn morning(&self, as_of: NaiveDate, at: At, chances: &StatusTable) -> Inputs {
        let lines = self.lines_before(as_of).to_vec();
        let verdicts = self.verdicts(as_of, at);
        let mut newest: HashMap<i64, &str> = HashMap::new();
        for (player, day, verdict) in &verdicts {
            if *day <= as_of {
                newest.insert(*player, verdict);
            }
        }
        let known = newest
            .into_iter()
            .filter(|(_, verdict)| *verdict == OUT)
            .map(|(player, _)| (player, Availability { out_next: true, ..Default::default() }))
            .collect();
        let standing: Vec<_> = verdicts.iter().filter(|(_, day, _)| *day >= as_of).cloned().collect();
        let statuses = standing_statuses(as_of, &standing, &lines, &HashSet::new(), chances);
        let mut ahead: HashMap<String, Vec<NaiveDate>> = HashMap::new();
        for (day, home, away) in &self.games[self.games.partition_point(|g| g.0 < as_of)..] {
            for team in [home, away] {
                ahead.entry(team.clone()).or_default().push(*day);
            }
        }
        let teams = self
            .seen
            .keys()
            .filter_map(|player| Some((*player, self.team_on(*player, as_of, at)?.to_string())))
            .collect();
        Inputs {
            season: self.label.clone(),
            as_of,
            lines,
            finished: HashSet::new(),
            ahead,
            priors: self.priors.clone(),
            prior_source: self.prior_source.clone(),
            teams,
            ages: self.ages.clone(),
            positions: self.positions.clone(),
            known,
            notes: HashMap::new(),
            analyst_notes: None,
            // read only to tell whether a note is still in force, and there are none
            last_played: HashMap::new(),
            statuses,
            status_table: chances.id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(n: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2025, 10, 20).unwrap() + Duration::days(i64::from(n))
    }

    fn played(player_id: i64, team: &str, n: u32) -> BoxLine {
        BoxLine {
            player_id,
            team: team.into(),
            game_id: format!("g{n}"),
            game_date: day(n),
            minutes: 30.0,
            stats: [10.0; 12],
        }
    }

    fn listed(player_id: i64, team: &str, report: u32, game: u32, status: &str) -> Listed {
        let status = status.to_string();
        Listed { report_day: day(report), player_id, game_date: day(game), team: team.into(), status }
    }

    fn season(lines: Vec<BoxLine>, listed: Vec<Listed>) -> Season {
        let games = (1..=40).step_by(2).map(|n| (day(n), "SAS".to_string(), "OKC".to_string())).collect();
        let none = HashMap::new;
        Season::new("2025-26".into(), lines, games, HashMap::new(), None, none(), HashMap::new(), listed)
    }

    fn verdict(s: &Season, player: i64, game: u32, as_of: u32, at: At) -> Option<String> {
        s.verdicts(day(as_of), at).into_iter().find(|v| v.0 == player && v.1 == day(game)).map(|v| v.2)
    }

    #[test]
    fn a_morning_knows_the_evening_before_and_an_evening_its_own_report() {
        let s = season(
            vec![played(1, "SAS", 1)],
            vec![
                listed(1, "SAS", 2, 3, "questionable"),
                listed(1, "SAS", 3, 3, "out"),
                listed(1, "SAS", 4, 5, "doubtful"),
            ],
        );
        assert_eq!(verdict(&s, 1, 3, 3, At::Morning).as_deref(), Some("questionable"));
        assert_eq!(verdict(&s, 1, 3, 3, At::Evening).as_deref(), Some("out"));
        // nothing of a report that is not out yet
        assert_eq!(verdict(&s, 1, 5, 4, At::Morning), None);
        let chances = StatusTable::default();
        assert!(!s.morning(day(3), At::Morning, &chances).known.contains_key(&1));
        assert!(s.morning(day(3), At::Evening, &chances).known[&1].out_next);
        assert_eq!(s.morning(day(3), At::Morning, &chances).statuses[&1], [(day(3), Some(0.15))]);
    }

    #[test]
    fn a_game_that_is_over_is_settled_by_its_box_score() {
        let lines = vec![played(1, "SAS", 3), played(2, "SAS", 1)];
        let s = season(
            lines,
            vec![
                listed(1, "SAS", 2, 3, "questionable"),
                listed(2, "SAS", 2, 3, "questionable"),
                listed(3, "SAS", 2, 3, "available"),
            ],
        );
        for at in [At::Morning, At::Evening] {
            assert_eq!(verdict(&s, 1, 3, 4, at).as_deref(), Some(AVAILABLE), "he played");
            assert_eq!(verdict(&s, 2, 3, 4, at).as_deref(), Some(OUT), "listed, and he did not");
            assert_eq!(verdict(&s, 3, 3, 4, at).as_deref(), Some(AVAILABLE), "free to play, and the coach did not");
            assert!(s.morning(day(4), at, &StatusTable::default()).known[&2].out_next);
            // a verdict three days old says nothing
            assert_eq!(verdict(&s, 2, 3, 6, at), None);
            assert!(s.morning(day(6), at, &StatusTable::default()).known.is_empty());
        }
    }

    #[test]
    fn a_player_is_on_the_team_he_was_last_seen_with() {
        let lines = vec![played(1, "SAS", 1), played(1, "OKC", 25), played(2, "OKC", 9), played(3, "OKC", 21)];
        let s = season(lines, vec![listed(1, "OKC", 22, 23, "out")]);
        let team = |player, as_of, at| s.team_on(player, day(as_of), at);
        assert_eq!(team(1, 22, At::Morning), Some("SAS"));
        // traded, and first seen with the new team on that evening's report
        assert_eq!(team(1, 22, At::Evening), Some("OKC"));
        assert_eq!(team(1, 23, At::Morning), Some("OKC"));
        // in the first two weeks, a player who comes in during them is on his team already
        assert_eq!(team(2, 1, At::Morning), Some("OKC"));
        // one who comes in later is on none until he has been seen
        assert_eq!((team(3, 1, At::Morning), team(3, 21, At::Evening)), (None, None));
        assert_eq!(team(3, 22, At::Morning), Some("OKC"));
    }

    #[test]
    fn a_morning_reads_nothing_of_its_own_day_on() {
        let s = season(vec![played(1, "SAS", 1), played(1, "SAS", 3), played(1, "SAS", 5)], Vec::new());
        let read = s.morning(day(3), At::Evening, &StatusTable::default());
        assert_eq!(read.lines.iter().map(|l| l.game_date).collect::<Vec<_>>(), [day(1)]);
        assert_eq!(read.ahead["SAS"].first(), Some(&day(3)));
        assert_eq!(read.ahead["SAS"].len(), 19);
    }
}
