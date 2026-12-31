//! A past season as facts, and any morning of it as the engine would have read it.
//!
//! A live morning reads tables that hold what is true now. A morning long past has to be put
//! together from what was already known then, and `Season::morning` is the one place that decides
//! what that is:
//!
//! - *box scores*: the games before the morning;
//! - *who was out or doubtful, and which teams had filed*: the NBA's injury report of 5:30 PM ET,
//!   the evening before for a morning (`At::Morning`), the day's own for the hour the lineups lock
//!   (`At::Evening`), read as the live feed is (`load::read_feed`). A game that is over is settled
//!   by its box score, as the live verdicts are: listed and without a line, he was out;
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

use crate::load::{read_feed, FeedVerdict, StatusTable, LAST_GAME_WITHIN_DAYS};
use crate::model::{Availability, BoxLine, Prior};
use crate::snapshot::Inputs;

/// The days from opening night in which a player who has not played yet is on the team he first plays for.
pub const OPENING_DAYS: i64 = 14;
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

    /// Whether every game of it has been played: each one of its last day has a line. Its earlier days are
    /// not asked, since a season keeps the games it called off.
    pub fn over(&self) -> bool {
        self.last_day().is_some_and(|last| {
            let there: HashSet<&str> = self.lines_from(last).iter().map(|l| l.team.as_str()).collect();
            let games = self.games.iter().rev().take_while(|g| g.0 == last);
            games.into_iter().all(|(_, home, away)| there.contains(home.as_str()) || there.contains(away.as_str()))
        })
    }

    /// The lines before `day`.
    pub fn lines_before(&self, day: NaiveDate) -> &[BoxLine] {
        &self.lines[..self.lines.partition_point(|l| l.game_date < day)]
    }

    /// The lines of `day` and after.
    pub fn lines_from(&self, day: NaiveDate) -> &[BoxLine] {
        &self.lines[self.lines.partition_point(|l| l.game_date < day)..]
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

    /// What the reports out by then said of each player's games, from the earliest last game a team
    /// can have had: the newest word on each, by player and day.
    fn verdicts(&self, as_of: NaiveDate, at: At) -> Vec<FeedVerdict> {
        let from = as_of - Duration::days(LAST_GAME_WITHIN_DAYS);
        let played: HashSet<(i64, NaiveDate)> = self
            .lines_before(as_of)
            .iter()
            .rev()
            .take_while(|l| l.game_date >= from)
            .map(|l| (l.player_id, l.game_date))
            .collect();
        let mut newest: BTreeMap<(i64, NaiveDate), &str> = BTreeMap::new();
        // a game is first on the report of the day before it
        for l in self.reported(from - Duration::days(1), as_of, at).filter(|l| l.game_date >= from) {
            newest.insert((l.player_id, l.game_date), &l.status);
        }
        newest
            .into_iter()
            .map(|((player_id, day), said)| {
                // a game that is over: he played it, or whoever was listed for it did not
                let settled = day < as_of;
                let verdict = match said {
                    said if !settled || said == AVAILABLE => said,
                    _ if played.contains(&(player_id, day)) => AVAILABLE,
                    _ => OUT,
                };
                FeedVerdict { player_id, day, verdict: verdict.to_string(), settled, ..Default::default() }
            })
            .collect()
    }

    /// The lines of the reports from the day `from` on that were out when the morning was priced, oldest first.
    fn reported(&self, from: NaiveDate, as_of: NaiveDate, at: At) -> impl Iterator<Item = &Listed> {
        let known = at.newest_report(as_of);
        let first = self.listed.partition_point(|l| l.report_day < from);
        self.listed[first..].iter().take_while(move |l| l.report_day <= known)
    }

    /// Everything the morning's build reads, as it stood then. `chances`: the chance behind each
    /// status.
    pub fn morning(&self, as_of: NaiveDate, at: At, chances: &StatusTable) -> Inputs {
        let lines = self.lines_before(as_of).to_vec();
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
        let filed: Vec<(NaiveDate, i64)> = self
            .reported(as_of - Duration::days(1), as_of, at)
            .filter(|l| l.game_date >= as_of)
            .map(|l| (l.game_date, l.player_id))
            .collect();
        let verdicts = self.verdicts(as_of, at);
        let feed = read_feed(as_of, &verdicts, &filed, &HashMap::new(), &lines, &teams, &ahead, chances);
        let ruled_out = Availability { out_next: true, ..Default::default() };
        let known = feed.out.keys().map(|player| (*player, ruled_out.clone()));
        Inputs {
            season: self.label.clone(),
            as_of,
            lines,
            finished: HashSet::new(),
            ahead,
            games: self.games.clone(),
            priors: self.priors.clone(),
            prior_source: self.prior_source.clone(),
            teams,
            ages: self.ages.clone(),
            positions: self.positions.clone(),
            known: known.collect(),
            notes: HashMap::new(),
            analyst_notes: None,
            // read only to tell whether a note is still in force, and there are none
            last_played: HashMap::new(),
            statuses: feed.statuses,
            status_table: chances.id,
            words: feed.words,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Word;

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
        s.verdicts(day(as_of), at).into_iter().find(|v| v.player_id == player && v.day == day(game)).map(|v| v.verdict)
    }

    #[test]
    fn a_season_is_over_once_each_game_of_its_last_day_is_in() {
        let mut s = season(vec![played(1, "SAS", 1), played(9, "OKC", 39)], vec![]);
        assert!(s.over());
        s.games.push((day(39), "LAL".into(), "DEN".into()));
        assert!(!s.over(), "the night's other game is still to come");
        s.lines.push(played(3, "DEN", 39));
        assert!(s.over());
        assert!(!season(vec![played(1, "SAS", 37)], vec![]).over());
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
            // he was out of that game, which says he was listed for it and nothing more of the next
            let morning = s.morning(day(4), at, &StatusTable::default());
            assert!(morning.known.is_empty() && morning.statuses.is_empty());
            let was_out = |player: i64| morning.words[&player].was_out;
            assert_eq!([was_out(1), was_out(2), was_out(3)], [false, true, false]);
            assert!(!morning.words[&2].filed);
        }
    }

    #[test]
    fn a_team_has_filed_once_a_report_that_is_out_names_one_of_its_players_for_its_next_game() {
        let lines = vec![played(1, "SAS", 1), played(2, "SAS", 1), played(9, "OKC", 1)];
        let s = season(lines, vec![listed(1, "SAS", 1, 1, "probable"), listed(1, "SAS", 3, 3, "available")]);
        let words = |at| s.morning(day(3), at, &StatusTable::default()).words;
        // the evening before, nobody had been named for the third day's game
        assert_eq!(words(At::Morning)[&2], Word::default());
        let (his, mates) = (words(At::Evening)[&1], words(At::Evening)[&2]);
        assert!(his.filed && his.available && mates.filed && !mates.available);
        // the other team never was: no word for its players
        assert!(!words(At::Evening).contains_key(&9));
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
