//! When an add counts, and when a scheduled one is made.
//!
//! A port of the frontend's `addsCountFrom`, `firstTipAt` and `oneDayTarget` (`lib/market.ts`) and
//! `pickupTiming` (`lib/pickups.ts`) ("Move browser processing to the server", step 1).
//!
//! ESPN puts an add made after a day's first tip, whoever plays in it, on the next day. So a pickup
//! for a day is first tried at the first tip of the day before (the backend's `attempt_window`). The
//! player it drops is off the roster only on the next day too, so his game that night still counts. A
//! day before without games has no tip to wait for: the pickup is made as that day begins.
//!
//! Times are Eastern wall-clock, as the board gives its tips. Nothing here reads a clock: the caller
//! sends the time.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use crate::week::board::LineupState;
use crate::week::source::WeekDay;

/// When a day's first game tips, off that day's board: the slate's first tip, not only the two
/// rosters'. None for another day's board, or a day without games. Where a lineup covers a week, the
/// board has to say which date its first game is on: without it, nobody knows when that is.
pub fn first_tip(board: &LineupState, day: NaiveDate) -> Option<NaiveDateTime> {
    let tip = NaiveTime::parse_from_str(board.first_game_time_et.as_deref()?, "%H:%M").ok()?;
    if board.nba_date.as_deref()?.parse() != Ok(day) {
        return None;
    }
    let date = match board.first_game_date.as_deref() {
        Some(date) => date.parse().ok()?,
        None if board.sport.days_per_period() > 1 => return None,
        None => day,
    };
    Some(date.and_time(tip))
}

/// The first day (index) an add made at `now` counts when that is no longer today: past the slate's
/// first tip, or once a game of either roster is under way or over (`started`), should the board lack
/// a tip time. None while today still counts.
pub fn adds_count_from(today: usize, tip: Option<NaiveDateTime>, now: NaiveDateTime, started: bool) -> Option<usize> {
    (started || tip.is_some_and(|tip| now >= tip)).then_some(today + 1)
}

/// The day the market searches when one is asked for: never one already played, nor one an add made
/// now no longer reaches. None once no day of the week is left. `first_open` is the week's first day
/// not yet played.
pub fn one_day_target(days: usize, first_open: Option<usize>, asked: usize, adds_from: Option<usize>) -> Option<usize> {
    let day = asked.max(adds_from.or(first_open).unwrap_or(0));
    (day < days).then_some(day)
}

/// When a pickup for `day` is made, in words. `boards` holds the week's boards by day, `adds_from` is
/// the first day an add made now counts once that is no longer today.
pub fn pickup_timing(
    days: &[WeekDay],
    boards: &[Option<LineupState>],
    day: usize,
    today: Option<usize>,
    adds_from: Option<usize>,
) -> String {
    let Some(WeekDay { dow, .. }) = days.get(day) else { return String::new() };
    let Some(before) = day.checked_sub(1) else { return format!("Made before {dow}'s first game") };
    let WeekDay { dow: eve, date, .. } = &days[before];
    if boards.get(before).and_then(Option::as_ref).is_some_and(|b| without_games(b, date)) {
        return if today == Some(before) {
            "Made right away: there are no games today".to_string()
        } else {
            format!("Made overnight into {eve}, a day without games")
        };
    }
    if today == Some(before) && adds_from == Some(day) {
        return "Made right away: today's games have started".to_string();
    }
    format!("Made at {eve}'s first tip-off")
}

/// When a pickup's waiver claim goes in, in words, from when the pickup would be made (`timing`, as `pickup_timing`
/// says it) for a day that starts as his waivers end. The evening before's is the last one in time.
pub fn claim_timing(timing: &str, day: usize, dow: &str) -> String {
    let goes_in = match timing.strip_prefix("Made ").filter(|_| day > 0) {
        Some(when) => format!("Claimed {when}"),
        None => "Claimed the evening before".to_string(),
    };
    format!("{goes_in}; ESPN runs claims early {dow}")
}

/// Whether the board is that date's (around ESPN's rollover it can be the next one's) and nobody in the
/// league plays on it.
pub(crate) fn without_games(board: &LineupState, date: &str) -> bool {
    board.nba_date.as_deref() == Some(date)
        && board.first_game_time_et.is_none()
        && !board.players.iter().any(|p| p.has_game_today)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::week::board::LineupPlayer;
    use crate::week::source::DayKind;

    const TODAY: usize = 1;

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 10).unwrap()
    }

    fn at(hour: u32, minute: u32) -> NaiveDateTime {
        day().and_hms_opt(hour, minute, 0).unwrap()
    }

    fn slate(tip: Option<&str>) -> LineupState {
        LineupState {
            nba_date: Some(day().to_string()),
            first_game_time_et: tip.map(str::to_string),
            ..Default::default()
        }
    }

    fn days() -> Vec<WeekDay> {
        let dows = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map(str::to_string);
        let day =
            |(index, dow)| WeekDay { index, date: format!("2026-11-{:02}", 9 + index), dow, kind: DayKind::Future };
        dows.into_iter().enumerate().map(day).collect()
    }

    /// A week whose days all have games, but those in `without`.
    fn boards(without: &[usize]) -> Vec<Option<LineupState>> {
        let board = |d: WeekDay| LineupState {
            nba_date: Some(d.date),
            ..slate((!without.contains(&d.index)).then_some("19:00"))
        };
        days().into_iter().map(board).map(Some).collect()
    }

    #[test]
    fn a_claim_goes_in_when_the_pickup_would_be_made_and_never_after_the_night_before() {
        let claimed = |day, today, adds_from| {
            let made = pickup_timing(&days(), &boards(&[2]), day, today, adds_from);
            claim_timing(&made, day, &days()[day].dow)
        };
        assert_eq!(claimed(5, Some(1), None), "Claimed at Fri's first tip-off; ESPN runs claims early Sat");
        assert_eq!(
            claimed(3, Some(1), None),
            "Claimed overnight into Wed, a day without games; ESPN runs claims early Thu"
        );
        let tipped = claimed(2, Some(1), Some(2));
        assert_eq!(tipped, "Claimed right away: today's games have started; ESPN runs claims early Wed");
        assert_eq!(claimed(0, None, None), "Claimed the evening before; ESPN runs claims early Mon");
    }

    #[test]
    fn the_slates_first_tip_moves_an_add_to_tomorrow() {
        let tip = first_tip(&slate(Some("16:00")), day());
        assert_eq!(tip, Some(at(16, 0)));
        assert_eq!(adds_count_from(TODAY, tip, at(15, 59), false), None);
        assert_eq!(adds_count_from(TODAY, tip, at(16, 0), false), Some(TODAY + 1));
    }

    #[test]
    fn a_game_under_way_says_so_without_a_tip_time() {
        assert_eq!(first_tip(&slate(None), day()), None);
        assert_eq!(adds_count_from(TODAY, None, at(23, 0), false), None);
        assert_eq!(adds_count_from(TODAY, None, at(12, 0), true), Some(TODAY + 1));
    }

    #[test]
    fn only_the_days_own_board_says_when_it_tips() {
        assert_eq!(first_tip(&slate(Some("16:00")), day().succ_opt().unwrap()), None);
    }

    #[test]
    fn a_weeks_first_kickoff_is_on_its_own_date() {
        let thursday = day() + chrono::Duration::days(2);
        let week = |first: Option<NaiveDate>| LineupState {
            sport: sport::Sport::Nfl,
            first_game_date: first.map(|d| d.to_string()),
            ..slate(Some("20:15"))
        };
        assert_eq!(first_tip(&week(Some(thursday)), day()), thursday.and_hms_opt(20, 15, 0));
        assert_eq!(first_tip(&week(None), day()), None);
    }

    #[test]
    fn the_one_day_search_never_asks_for_a_day_an_add_cannot_reach() {
        let target = |asked, from| one_day_target(7, Some(TODAY), asked, from);
        assert_eq!(target(TODAY, None), Some(TODAY));
        assert_eq!(target(0, None), Some(TODAY));
        assert_eq!(target(6, None), Some(6));
        assert_eq!(target(TODAY, Some(TODAY + 1)), Some(TODAY + 1));
        // The last day after its first tip: an add counts next week.
        assert_eq!(target(6, Some(7)), None);
        assert_eq!(one_day_target(0, None, 0, None), None);
    }

    #[test]
    fn a_pickup_goes_at_the_first_tip_of_the_day_before() {
        let timing = |day, from| pickup_timing(&days(), &boards(&[]), day, Some(TODAY), from);
        assert_eq!(timing(5, None), "Made at Fri's first tip-off");
        assert_eq!(timing(TODAY + 1, Some(TODAY + 1)), "Made right away: today's games have started");
        assert_eq!(timing(0, None), "Made before Mon's first game");
        assert_eq!(timing(9, None), "");
    }

    #[test]
    fn with_no_games_the_day_before_it_goes_as_that_day_begins() {
        let timing = |day| pickup_timing(&days(), &boards(&[TODAY, 3]), day, Some(TODAY), None);
        assert_eq!(timing(4), "Made overnight into Thu, a day without games");
        assert_eq!(timing(TODAY + 1), "Made right away: there are no games today");
    }

    #[test]
    fn a_day_nobody_could_read_isnt_called_empty() {
        let says = |thursday: Option<LineupState>| {
            let mut boards = boards(&[3]);
            boards[3] = thursday;
            pickup_timing(&days(), &boards, 4, Some(TODAY), None)
        };
        let empty = boards(&[3])[3].clone().unwrap();
        assert_eq!(says(Some(empty.clone())), "Made overnight into Thu, a day without games");
        assert_eq!(says(None), "Made at Thu's first tip-off");
        // Another day's board, and one that lacks a tip but has a player with a game.
        let friday = LineupState { nba_date: Some(days()[4].date.clone()), ..empty.clone() };
        assert_eq!(says(Some(friday)), "Made at Thu's first tip-off");
        let players = vec![LineupPlayer { has_game_today: true, ..Default::default() }];
        assert_eq!(says(Some(LineupState { players, ..empty })), "Made at Thu's first tip-off");
    }
}
