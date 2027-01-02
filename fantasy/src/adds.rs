//! The adds a team has left: what the league allows this matchup, what ESPN counts as made, and what
//! is already waiting to be made.
//!
//! A port of the frontend's `lib/matchup-adds.ts` ("Move browser processing to the server", step 1).
//! ESPN's counter holds every add the team made this matchup, wherever it was made. A limit per game
//! day is still a matchup total, usable on any day: that many for each of the matchup's days with
//! games on ESPN's schedule, and unknown until that schedule can be read. The backend reads all of it
//! (`services/acquisitions.py`) and sends it as it stands. Pickups still to be made, and an add
//! staged on the desk, take adds the counter doesn't show yet, so they are counted beside it.

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// ESPN's limits on adds and the team's use of them, as the backend reads them.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
pub struct Acquisitions {
    pub per: Per,
    /// The matchup's total, once known.
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub per_game_day: Option<i64>,
    #[serde(default)]
    pub game_days: Option<i64>,
    #[serde(default)]
    pub matchup_start: Option<NaiveDate>,
    #[serde(default)]
    pub matchup_end: Option<NaiveDate>,
    #[serde(default)]
    pub matchup_used: i64,
    #[serde(default)]
    pub season_limit: Option<i64>,
    #[serde(default)]
    pub season_used: i64,
    /// A claim on a player on waivers names an amount of the league's budget. None when nobody said.
    #[serde(default)]
    pub bids: Option<bool>,
}

/// What the league's limit is counted over.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "AddsPer")]
#[serde(rename_all = "snake_case")]
pub enum Per {
    #[default]
    Matchup,
    GameDay,
}

/// How the league sets the matchup's adds: a known total, one whose days aren't counted yet, or no
/// limit.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "AddsLimitKind")]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Total,
    Uncounted,
    None,
}

/// The matchup's adds: what is used, waiting and staged, and what that leaves.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatchupAdds {
    /// ESPN's count of the team's adds this matchup.
    pub used: i64,
    pub kind: Kind,
    /// The matchup's total, when `kind` is `total`.
    pub total: Option<i64>,
    pub per_game_day: Option<i64>,
    pub game_days: Option<i64>,
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    /// Pickups waiting on this matchup's days; none when its dates are unknown.
    pub scheduled: Option<i64>,
    /// Adds staged on the desk that count this matchup.
    pub staged: i64,
    /// The total less what is used, scheduled and staged.
    pub left: Option<i64>,
    /// What a season cap leaves after every pickup waiting and every add staged, a later matchup's too.
    pub season_left: Option<i64>,
    pub season_used: i64,
    pub season_limit: Option<i64>,
    /// What can still be added this matchup: the tighter of the matchup's room and the season's. None
    /// when neither caps it, and while the matchup's total isn't counted (the season's room alone
    /// could promise more than the matchup allows).
    pub room: Option<i64>,
}

/// The matchup's adds. `pending` are the days of the team's pickups still to be made; `staged` the
/// days the desk's adds count from (none: past this week, like one made after its last first tip).
pub fn matchup_adds(acq: &Acquisitions, pending: &[NaiveDate], staged: &[Option<NaiveDate>]) -> MatchupAdds {
    let dates = acq.matchup_start.zip(acq.matchup_end);
    let inside = |day: NaiveDate| dates.is_some_and(|(start, end)| start <= day && day <= end);
    let by_day = acq.per == Per::GameDay;
    let kind = match (acq.limit, acq.per_game_day) {
        (Some(_), _) => Kind::Total,
        (None, Some(_)) if by_day => Kind::Uncounted,
        _ => Kind::None,
    };
    let scheduled = dates.map(|_| pending.iter().filter(|&&d| inside(d)).count() as i64);
    // Without the matchup's dates a staged add can't be placed in it: one made now still counts in it.
    let staged_here = staged.iter().flatten().filter(|&&d| dates.is_none() || inside(d)).count() as i64;
    let left = acq.limit.map(|total| (total - acq.matchup_used - scheduled.unwrap_or(0) - staged_here).max(0));
    let waiting = (pending.len() + staged.len()) as i64;
    let season_left = acq.season_limit.map(|cap| (cap - acq.season_used - waiting).max(0));
    let room = match kind {
        Kind::Uncounted => None,
        _ => left.into_iter().chain(season_left).min(),
    };
    MatchupAdds {
        used: acq.matchup_used,
        kind,
        total: acq.limit,
        per_game_day: acq.per_game_day.filter(|_| by_day),
        game_days: acq.game_days.filter(|_| by_day),
        start: acq.matchup_start,
        end: acq.matchup_end,
        scheduled,
        staged: staged_here,
        left,
        season_left,
        season_used: acq.season_used,
        season_limit: acq.season_limit,
        room,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, day).unwrap()
    }

    /// One add per game day over a seven-day matchup, Nov 23 to 29, three made.
    fn league() -> Acquisitions {
        Acquisitions {
            per: Per::GameDay,
            limit: Some(7),
            per_game_day: Some(1),
            game_days: Some(7),
            matchup_start: Some(d(23)),
            matchup_end: Some(d(29)),
            matchup_used: 3,
            season_limit: None,
            season_used: 21,
            bids: None,
        }
    }

    fn unlimited() -> Acquisitions {
        Acquisitions { per: Per::Matchup, limit: None, per_game_day: None, game_days: None, ..league() }
    }

    #[test]
    fn espns_count_leaves_the_rest_of_the_total() {
        let a = matchup_adds(&league(), &[], &[]);
        assert_eq!((a.used, a.kind, a.total, a.left, a.room), (3, Kind::Total, Some(7), Some(4), Some(4)));
        assert_eq!((a.scheduled, a.staged, a.season_left), (Some(0), 0, None));
    }

    #[test]
    fn a_pickup_waiting_takes_one_in_its_own_matchup_only() {
        let a = matchup_adds(&league(), &[d(27), d(29), d(30)], &[]);
        assert_eq!((a.scheduled, a.left), (Some(2), Some(2)));
    }

    #[test]
    fn a_staged_add_counts_where_it_lands() {
        let left = |day| matchup_adds(&league(), &[], &[day]).left;
        assert_eq!(left(Some(d(28))), Some(3));
        assert_eq!(left(None), Some(4));
        assert_eq!(left(Some(d(30))), Some(4));
    }

    #[test]
    fn nothing_left_is_never_below_zero() {
        let a = matchup_adds(&Acquisitions { matchup_used: 7, ..league() }, &[d(28)], &[]);
        assert_eq!((a.left, a.room), (Some(0), Some(0)));
    }

    #[test]
    fn an_uncounted_total_promises_no_room() {
        let uncounted = Acquisitions { limit: None, game_days: None, ..league() };
        let a = matchup_adds(&uncounted, &[d(28)], &[]);
        assert_eq!(
            (a.kind, a.per_game_day, a.left, a.scheduled, a.room),
            (Kind::Uncounted, Some(1), None, Some(1), None)
        );
        // A season cap's room is no stand-in for the matchup's unknown one.
        let capped = matchup_adds(&Acquisitions { season_limit: Some(40), ..uncounted }, &[], &[]);
        assert_eq!((capped.season_left, capped.room), (Some(19), None));
    }

    #[test]
    fn with_no_matchup_limit_the_seasons_room_is_what_is_left() {
        let a = matchup_adds(&unlimited(), &[], &[]);
        assert_eq!((a.kind, a.left, a.per_game_day, a.room), (Kind::None, None, None, None));
        let capped = matchup_adds(&Acquisitions { season_limit: Some(40), ..unlimited() }, &[], &[]);
        assert_eq!(capped.room, Some(19));
    }

    #[test]
    fn without_the_matchups_dates_only_a_staged_add_is_placed_in_it() {
        let undated = Acquisitions { matchup_start: None, matchup_end: None, ..league() };
        let a = matchup_adds(&undated, &[d(28)], &[Some(d(28))]);
        assert_eq!((a.scheduled, a.staged, a.left), (None, 1, Some(3)));
    }

    #[test]
    fn a_season_cap_binds_when_it_is_tighter() {
        let near = |used| Acquisitions { season_limit: Some(25), season_used: used, ..league() };
        let a = matchup_adds(&near(21), &[d(28), NaiveDate::from_ymd_opt(2026, 12, 2).unwrap()], &[]);
        assert_eq!((a.left, a.season_left, a.room), (Some(3), Some(2), Some(2)));
        // An add for the next matchup leaves this one's room alone but still takes one of the season's.
        let later = matchup_adds(&near(24), &[], &[None]);
        assert_eq!((later.left, later.season_left, later.room), (Some(4), Some(0), Some(0)));
    }
}
