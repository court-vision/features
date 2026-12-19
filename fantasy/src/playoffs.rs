//! Fantasy playoffs: which weeks a league's title is decided in, and how many games each NBA team
//! plays in them (the backend's `services/valuation/playoffs.py`, ported for step 5a of the "Facts
//! in Python, processing in Rust" plan).
//!
//! **Which weeks.**
//!
//! - ESPN: the matchup periods after `period_count` are the playoffs, `ceil(log2(playoff teams))`
//!   rounds of them. `periods` maps every period, playoffs included, to its weeks, and those are the
//!   calendar's week numbers. A period missing from the map is laid end to end after the last week
//!   the map does give, `playoff_period_length` weeks a round.
//! - Yahoo: `playoff_start_week` through `end_week`, read as the calendar's weeks (the source says
//!   so: `yahoo_weeks_assumed`).
//! - No league, or settings that can't answer: ESPN's default shape, two rounds of two weeks that end
//!   a week before the calendar does.
//!
//! **Light nights.** A game on a night with at most seven NBA games is one a daily-lineup manager
//! can nearly always start. The count is shown, not weighed: the congestion term prices collisions
//! for the manager's own roster.
//!
//! Pure: the league's settings and the calendar are the inputs.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::boards::{int_of, Week};

const DEFAULT_ROUNDS: i64 = 2;
const DEFAULT_ROUND_WEEKS: i64 = 2;
const DEFAULT_WEEKS_UNPLAYED: i64 = 1;
/// A night with this many NBA games or fewer is a light night.
pub const LIGHT_NIGHT_MAX_GAMES: usize = 7;

/// The calendar weeks a league's playoffs are played in.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    /// In round order.
    pub weeks: Vec<i64>,
    /// league | espn_default | yahoo_weeks_assumed
    pub source: &'static str,
    pub rounds: i64,
    pub round_weeks: Vec<Vec<i64>>,
}

impl Window {
    pub fn label(&self) -> String {
        let (Some(first), Some(last)) = (self.weeks.iter().min(), self.weeks.iter().max()) else {
            return "no playoff weeks".to_string();
        };
        if first == last {
            format!("week {first}")
        } else {
            format!("weeks {first}-{last}")
        }
    }
}

/// ESPN's default shape laid over a calendar of `calendar_weeks` weeks.
pub fn default_window(calendar_weeks: i64) -> Window {
    let last = calendar_weeks - DEFAULT_WEEKS_UNPLAYED;
    let first = last - DEFAULT_ROUNDS * DEFAULT_ROUND_WEEKS + 1;
    if calendar_weeks <= 0 || first < 1 {
        return Window { weeks: Vec::new(), source: "espn_default", rounds: 0, round_weeks: Vec::new() };
    }
    let round_weeks = (0..DEFAULT_ROUNDS)
        .map(|r| (first + r * DEFAULT_ROUND_WEEKS..first + (r + 1) * DEFAULT_ROUND_WEEKS).collect())
        .collect();
    Window { weeks: (first..=last).collect(), source: "espn_default", rounds: DEFAULT_ROUNDS, round_weeks }
}

fn int_at(settings: &Value, key: &str) -> Option<i64> {
    settings.get(key).and_then(int_of)
}

/// The league's playoff weeks from its synced matchup periods, ESPN's default whenever they can't
/// answer: no league, never synced, fewer than two playoff teams, weeks outside the calendar.
pub fn playoff_window(matchup_periods: Option<&Value>, provider: Option<&str>, calendar_weeks: i64) -> Window {
    let empty = Value::Null;
    let mp = matchup_periods.unwrap_or(&empty);
    if provider == Some("yahoo") {
        let start = int_at(mp, "playoff_start_week").filter(|s| *s != 0);
        let end = int_at(mp, "end_week").filter(|e| *e != 0).unwrap_or(calendar_weeks);
        let weeks: Vec<i64> = match start {
            Some(start) => (start.max(1)..=end.min(calendar_weeks)).collect(),
            None => Vec::new(),
        };
        if !weeks.is_empty() {
            let round_weeks = weeks.iter().map(|w| vec![*w]).collect();
            return Window { rounds: weeks.len() as i64, weeks, source: "yahoo_weeks_assumed", round_weeks };
        }
        return default_window(calendar_weeks);
    }

    let regular = int_at(mp, "period_count").filter(|n| *n != 0);
    let teams = int_at(mp, "playoff_team_count").filter(|n| *n >= 2);
    let (Some(regular), Some(teams)) = (regular, teams) else {
        return default_window(calendar_weeks);
    };
    // ceil(log2(teams)): the rounds a bracket of that many teams plays
    let rounds = i64::from(64 - (teams as u64 - 1).leading_zeros());
    let length = int_at(mp, "playoff_period_length").filter(|n| *n != 0).unwrap_or(1).max(1);
    let periods = mp.get("periods").and_then(Value::as_object);
    let weeks_of = |period: &Value| -> Vec<i64> {
        period.as_array().map(|ws| ws.iter().filter_map(int_of).collect()).unwrap_or_default()
    };

    // where a period is missing from the map, rounds are laid end to end after the last week the map
    // gives the regular season (or after its periods)
    let known_last = periods
        .into_iter()
        .flatten()
        .filter(|(p, _)| p.trim().parse::<i64>().unwrap_or(0) <= regular)
        .flat_map(|(_, ws)| weeks_of(ws))
        .filter(|w| *w != 0)
        .max()
        .unwrap_or(regular);
    let mut cursor = known_last.saturating_add(1);
    let mut round_weeks: Vec<Vec<i64>> = Vec::new();
    for r in 0..rounds {
        let key = (regular.saturating_add(1 + r)).to_string();
        let mut mapped = periods.and_then(|p| p.get(&key)).map(weeks_of).unwrap_or_default();
        mapped.sort();
        if mapped.is_empty() {
            // a round that would run past the calendar falls back to the default below
            if cursor < 1 || cursor.saturating_add(length - 1) > calendar_weeks {
                return default_window(calendar_weeks);
            }
            mapped = (cursor..cursor + length).collect();
        }
        cursor = mapped.iter().max().copied().unwrap_or(cursor).saturating_add(1);
        round_weeks.push(mapped);
    }

    let weeks: Vec<i64> = round_weeks.iter().flatten().copied().collect();
    let (Some(first), Some(last)) = (weeks.iter().min(), weeks.iter().max()) else {
        return default_window(calendar_weeks);
    };
    if *first < 1 || *last > calendar_weeks {
        return default_window(calendar_weeks);
    }
    Window { weeks, source: "league", rounds, round_weeks }
}

/// One NBA team's schedule inside a playoff window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamGames {
    pub games: i64,
    /// Games on light nights.
    pub light: i64,
    /// Games in each playoff week, window order.
    pub per_week: Vec<i64>,
    pub back_to_backs: i64,
}

/// Every team's playoff-window games.
#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    pub window: Window,
    pub teams: BTreeMap<String, TeamGames>,
}

impl Schedule {
    pub fn mean_games(&self) -> f64 {
        if self.teams.is_empty() {
            return 0.0;
        }
        self.teams.values().map(|t| t.games).sum::<i64>() as f64 / self.teams.len() as f64
    }

    /// The fewest and the most games any team plays in the window.
    pub fn span(&self) -> (i64, i64) {
        let games = || self.teams.values().map(|t| t.games);
        (games().min().unwrap_or(0), games().max().unwrap_or(0))
    }
}

/// Each team's games, light-night games and back-to-backs inside `window`. Weeks outside it are
/// ignored, so the whole season may be passed; back-to-backs count across week boundaries inside
/// the window.
pub(crate) fn playoff_schedule(window: &Window, weeks: &[Week]) -> Schedule {
    let wanted: Vec<&Week> = window.weeks.iter().filter_map(|n| weeks.iter().find(|w| w.number == *n)).collect();
    let names: BTreeSet<&String> = wanted.iter().flat_map(|w| w.days.iter().flatten()).collect();
    let mut teams: BTreeMap<String, TeamGames> = names.into_iter().map(|t| (t.clone(), TeamGames::default())).collect();
    if wanted.is_empty() {
        return Schedule { window: window.clone(), teams };
    }
    let none: Vec<String> = Vec::new();
    let mut yesterday: &Vec<String> = &none;
    for w in wanted {
        let mut week_games: BTreeMap<&String, i64> = BTreeMap::new();
        for day in &w.days {
            let light = day.len() / 2 <= LIGHT_NIGHT_MAX_GAMES;
            for t in day {
                let team = teams.get_mut(t).expect("every team of the window");
                team.games += 1;
                *week_games.entry(t).or_insert(0) += 1;
                if light {
                    team.light += 1;
                }
                if yesterday.binary_search(t).is_ok() {
                    team.back_to_backs += 1;
                }
            }
            yesterday = day;
        }
        for (name, team) in teams.iter_mut() {
            team.per_week.push(week_games.get(name).copied().unwrap_or(0));
        }
    }
    Schedule { window: window.clone(), teams }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use serde_json::json;

    #[test]
    fn default_window_is_two_rounds_of_two_weeks() {
        let w = default_window(24);
        assert_eq!(w.weeks, vec![20, 21, 22, 23]);
        assert_eq!(w.round_weeks, vec![vec![20, 21], vec![22, 23]]);
        assert_eq!(w.label(), "weeks 20-23");
        assert!(default_window(4).weeks.is_empty());
        assert_eq!(default_window(4).label(), "no playoff weeks");
    }

    #[test]
    fn espn_periods_place_the_rounds() {
        let mp = json!({"period_count": 19, "playoff_team_count": 6, "playoff_period_length": 1,
                        "periods": {"1": [1], "19": [19], "20": [20, 21], "21": [22], "22": [23]}});
        let w = playoff_window(Some(&mp), Some("espn"), 24);
        assert_eq!(w.source, "league");
        assert_eq!(w.rounds, 3);
        assert_eq!(w.round_weeks, vec![vec![20, 21], vec![22], vec![23]]);
        // a period the map leaves out is laid after the last week it gives
        let mp = json!({"period_count": 19, "playoff_team_count": 4, "playoff_period_length": 2,
                        "periods": {"19": [19]}});
        let w = playoff_window(Some(&mp), Some("espn"), 24);
        assert_eq!(w.round_weeks, vec![vec![20, 21], vec![22, 23]]);
        // past the calendar, or fewer than two playoff teams: the default
        assert_eq!(playoff_window(Some(&mp), Some("espn"), 22).source, "espn_default");
        let one = json!({"period_count": 19, "playoff_team_count": 1});
        assert_eq!(playoff_window(Some(&one), Some("espn"), 24).source, "espn_default");
        assert_eq!(playoff_window(None, None, 24).source, "espn_default");
    }

    #[test]
    fn rounds_are_the_bracket_depth() {
        for (teams, rounds) in [(2, 1), (3, 2), (4, 2), (5, 3), (8, 3), (9, 4)] {
            let mp = json!({"period_count": 2, "playoff_team_count": teams});
            assert_eq!(playoff_window(Some(&mp), Some("espn"), 30).rounds, rounds, "{teams} teams");
        }
    }

    #[test]
    fn yahoo_weeks_are_read_as_the_calendars() {
        let mp = json!({"playoff_start_week": "21", "end_week": 23});
        let w = playoff_window(Some(&mp), Some("yahoo"), 24);
        assert_eq!(w.weeks, vec![21, 22, 23]);
        assert_eq!(w.source, "yahoo_weeks_assumed");
        assert_eq!(w.round_weeks, vec![vec![21], vec![22], vec![23]]);
        assert_eq!(playoff_window(Some(&json!({})), Some("yahoo"), 24).source, "espn_default");
    }

    #[test]
    fn schedule_counts_games_light_nights_and_back_to_backs() {
        let day = |teams: &[&str]| teams.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let start = NaiveDate::from_ymd_opt(2027, 3, 22).unwrap();
        let weeks = vec![
            Week { number: 1, start, days: vec![day(&["AAA", "BBB"]), day(&["AAA"])] },
            Week { number: 2, start, days: vec![day(&["AAA", "BBB"]), day(&[])] },
            Week { number: 3, start, days: vec![day(&["BBB"])] },
        ];
        let window = Window { weeks: vec![1, 2], source: "league", rounds: 2, round_weeks: vec![vec![1], vec![2]] };
        let s = playoff_schedule(&window, &weeks);
        assert_eq!(s.teams["AAA"], TeamGames { games: 3, light: 3, per_week: vec![2, 1], back_to_backs: 2 });
        assert_eq!(s.teams["BBB"], TeamGames { games: 2, light: 2, per_week: vec![1, 1], back_to_backs: 0 });
        assert_eq!(s.span(), (2, 3));
        assert_eq!(s.mean_games(), 2.5);
    }
}
