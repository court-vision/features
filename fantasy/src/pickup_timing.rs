//! When an add counts, and when a scheduled one is made.
//!
//! A port of the frontend's `addsCountFrom`, `firstTipAt` and `oneDayTarget` (`lib/market.ts`) and
//! `pickupTiming` (`lib/pickups.ts`) ("Move browser processing to the server", step 1).
//!
//! ESPN puts an add made after a day's first tip, whoever plays in it, on the next day. So a pickup
//! for a day is first tried at the first tip of the day before; when the player it drops plays that
//! day, it waits for the rollover so his game still counts (the backend's `attempt_window`).
//!
//! Times are Eastern wall-clock, as the board gives its tips. Nothing here reads a clock: the caller
//! sends the time.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use crate::week::board::LineupState;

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

/// The player a pickup drops: his name, and whether he plays each day of the week.
pub struct Leaving<'a> {
    pub name: &'a str,
    pub plays: &'a [bool],
}

/// When a pickup for `day` is made, in words. `dows` names the week's days ("Mon"), `adds_from` is
/// the first day an add made now counts once that is no longer today.
pub fn pickup_timing(
    dows: &[String],
    day: usize,
    drop: Option<&Leaving>,
    today: Option<usize>,
    adds_from: Option<usize>,
) -> String {
    let Some(dow) = dows.get(day) else { return String::new() };
    let Some(before) = day.checked_sub(1) else { return format!("Made before {dow}'s first game") };
    let eve = &dows[before];
    if let Some(drop) = drop.filter(|d| d.plays.get(before).copied().unwrap_or(false)) {
        return format!("Made overnight into {dow}, after {} plays {eve}", last_name(drop.name));
    }
    if today == Some(before) && adds_from == Some(day) {
        return "Made right away: today's games have started".to_string();
    }
    format!("Made at {eve}'s first tip-off")
}

fn last_name(name: &str) -> &str {
    name.split_once(' ').map(|(_, last)| last).filter(|last| !last.is_empty()).unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn dows() -> Vec<String> {
        ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map(str::to_string).to_vec()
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
    fn a_pickup_waits_for_the_game_of_the_player_it_drops() {
        let plays_friday = [false, true, false, false, true, false, false];
        let barnes = Leaving { name: "Scottie Barnes", plays: &plays_friday };
        assert_eq!(
            pickup_timing(&dows(), 5, Some(&barnes), Some(TODAY), None),
            "Made overnight into Sat, after Barnes plays Fri"
        );
        assert_eq!(pickup_timing(&dows(), 4, Some(&barnes), Some(TODAY), None), "Made at Thu's first tip-off");
    }

    #[test]
    fn otherwise_it_goes_at_the_first_tip_of_the_day_before() {
        let timing = |day, from| pickup_timing(&dows(), day, None, Some(TODAY), from);
        assert_eq!(timing(5, None), "Made at Fri's first tip-off");
        assert_eq!(timing(TODAY + 1, Some(TODAY + 1)), "Made right away: today's games have started");
        assert_eq!(timing(0, None), "Made before Mon's first game");
        assert_eq!(timing(9, None), "");
    }

    #[test]
    fn a_last_name_keeps_its_suffix() {
        assert_eq!(last_name("Jaren Jackson Jr."), "Jackson Jr.");
        assert_eq!(last_name("Nene"), "Nene");
    }
}
