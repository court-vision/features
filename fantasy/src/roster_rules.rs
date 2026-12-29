//! The roster's rules: who can be dropped, which adds can be made, and the week's staged moves once a
//! player has left. (`week::without_dropped` gives the lineups as they stand then.)
//!
//! A port of the frontend's `lib/drops.ts` and `rosterRoom` (`lib/market.ts`) ("Move browser
//! processing to the server", step 1). The backend refuses the same cases when it makes a move
//! (`services/roster_transaction_service.py`), and ESPN has the last word; these say why before
//! anyone asks, in the sentence the desk and the terminal show.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::lineup_rules::unstage_leaving;
use crate::week::board::{LineupState, Staged};

/// A player a move names.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "NamedPlayer")]
pub struct Named {
    pub id: i64,
    pub name: String,
}

/// The week's staging with a player's moves taken back from the first day he is gone, each with the
/// swap it made. Before it he still plays, so those moves stay. `boards` are the ones the staging was
/// made on; a day without one is left alone.
pub fn unstage_from(
    boards: &[Option<LineupState>],
    staged: &BTreeMap<usize, Staged>,
    id: i64,
    from: usize,
) -> BTreeMap<usize, Staged> {
    let taken_back = |(&day, s): (&usize, &Staged)| {
        let board = boards.get(day).and_then(Option::as_ref).filter(|_| day >= from);
        (day, board.map_or_else(|| s.clone(), |b| unstage_leaving(b, s, id)))
    };
    staged.iter().map(taken_back).collect()
}

/// Open roster spots: room to add without dropping anyone.
pub fn roster_room(board: &LineupState) -> i64 {
    let ir = board.sport.slots().ir();
    let spots: i64 = board.slots.iter().filter(|s| s.slot_id != ir).map(|s| s.count).sum();
    let held = board.players.iter().filter(|p| p.lineup_slot_id != ir).count() as i64;
    (spots - held).max(0)
}

/// Why nothing can be written to a team, as a sentence.
pub fn write_blocked(reason: Option<&str>) -> &'static str {
    match reason {
        Some("writes_disabled") => "Lineup changes from Court Vision are switched off right now.",
        Some("no_credentials") => "Add your ESPN cookies in Account to edit your lineup here.",
        Some("not_team_owner") => "The stored ESPN login doesn't own this team.",
        Some("no_scoring_period") => "ESPN hasn't opened today's lineup yet.",
        Some("provider_not_supported") => "Lineup editing is available for ESPN teams.",
        Some("provider_read_only") => "This Yahoo connection is read-only, so make lineup changes on Yahoo.",
        Some("team_id_unresolved") => "Couldn't match this team on ESPN — check the team name in Account.",
        _ => "Lineup changes aren't available for this team right now.",
    }
}

/// What holds a team's players where they are, whatever the move.
#[derive(Clone, Debug, Default)]
pub struct Holds {
    /// The players the user protected: never dropped.
    pub protected: BTreeSet<i64>,
    /// The players the team's stream lanes hold their spots with.
    pub lane_holders: BTreeSet<i64>,
    /// The team's pickups still to be made.
    pub pending: Vec<Pending>,
    /// The first and last days of the week on screen: a pickup in it is named by its weekday.
    pub week: Option<(NaiveDate, NaiveDate)>,
}

impl Holds {
    fn dropping(&self, id: i64) -> Option<&Pending> {
        self.pending.iter().find(|p| p.drop == Some(id))
    }

    /// A pickup's day: "Thu" in the week on screen, else "11/19".
    fn day(&self, p: &Pending) -> String {
        let here = self.week.is_some_and(|(start, end)| start <= p.date && p.date <= end);
        p.date.format(if here { "%a" } else { "%-m/%-d" }).to_string()
    }
}

/// A pickup still to be made.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "PendingPickup")]
pub struct Pending {
    pub add: Named,
    #[serde(default)]
    pub drop: Option<i64>,
    pub date: NaiveDate,
    /// What the backend stores it as, for calling it off.
    #[serde(default)]
    pub id: Option<i64>,
    /// A stream lane's: the lane made it and calls it off.
    #[serde(default)]
    pub lane: bool,
}

const LANE_HOLDS: &str = "A stream lane is streaming his spot: stop it to drop him.";

/// A drop on its own, made now.
pub struct Drop<'a> {
    pub player: &'a Named,
    /// Today's board as ESPN holds it.
    pub board: Option<&'a LineupState>,
    /// Today's first tip has passed: ESPN takes the drop off tomorrow's roster and he plays out
    /// today, so today's lock doesn't hold it.
    pub after_tip: bool,
    /// Tomorrow's board, when read: after the tip he is looked for there.
    pub tomorrow: Option<&'a LineupState>,
    /// The add staged on the desk already drops him.
    pub in_staged_add: bool,
    /// The sample desk writes to nothing, so ESPN's own gate doesn't hold it.
    pub sample: bool,
}

/// Why a player can't be dropped now; none when he can.
pub fn drop_refusal(d: &Drop, holds: &Holds) -> Option<String> {
    let name = &d.player.name;
    let Some(board) = d.board else { return Some("Dropping from here needs an ESPN team.".to_string()) };
    if !d.sample && !board.can_write {
        return Some(write_blocked(board.write_blocked_reason.as_deref()).to_string());
    }
    let (roster, whose) = match d.tomorrow.filter(|_| d.after_tip) {
        Some(tomorrow) => (tomorrow, "tomorrow's"),
        None => (board, "today's"),
    };
    if gone_after(d.player.id, board, d.tomorrow.filter(|_| d.after_tip)) {
        return Some(dropped_already(name));
    }
    let Some(on_board) = roster.players.iter().find(|p| p.player_id == d.player.id) else {
        return Some(format!("{name} isn't on {whose} ESPN roster."));
    };
    if holds.protected.contains(&d.player.id) {
        return Some(protected(name));
    }
    if on_board.locked && !d.after_tip {
        return Some(if on_board.game_started {
            format!("{name} is locked until tomorrow: his game has started.")
        } else {
            format!("{name} is locked on ESPN today.")
        });
    }
    if holds.lane_holders.contains(&d.player.id) {
        return Some(LANE_HOLDS.to_string());
    }
    if let Some(p) = holds.dropping(d.player.id) {
        return Some(format!(
            "{name} is already being dropped for {} on {}: cancel that pickup to drop him now.",
            p.add.name,
            holds.day(p)
        ));
    }
    d.in_staged_add.then(|| "The add staged in the tray already drops him.".to_string())
}

/// He is on one day's board and the next day's leaves him out: a move already made drops him from
/// the next day (an add and drop after the day's first tip: ESPN keeps him on the day's roster,
/// "flagged as dropped", and refuses any other move of him). An unread next day says nothing.
pub fn gone_after(id: i64, day: &LineupState, next: Option<&LineupState>) -> bool {
    let on = |b: &LineupState| b.players.iter().any(|p| p.player_id == id);
    next.is_some_and(|next| on(day) && !on(next))
}

fn dropped_already(name: &str) -> String {
    format!("{name} is dropped already: a move made earlier takes him off tomorrow's roster.")
}

fn protected(name: &str) -> String {
    format!("{name} is protected: unprotect him to drop him.")
}

/// An add, with the drop it rides on.
pub struct Add<'a> {
    pub player: &'a Named,
    pub on_waivers: bool,
    /// Who leaves; none into an open spot.
    pub drop: Option<&'a Named>,
    /// Today's board as ESPN holds it: what an add made now is checked against.
    pub board: Option<&'a LineupState>,
    /// Scheduled for a later day, not made now.
    pub scheduled: bool,
    /// Today's first tip has passed: an add made now counts from tomorrow.
    pub after_tip: bool,
    /// Tomorrow's board, when read: after the tip the add joins that roster, where whoever was dropped
    /// tonight has left his spot open.
    pub tomorrow: Option<&'a LineupState>,
    pub sample: bool,
}

/// Why an add can't be made (or scheduled); none when it can. Locks and waivers on a later day are
/// the server's to wait out when the day comes.
pub fn add_refusal(a: &Add, holds: &Holds) -> Option<String> {
    let name = &a.player.name;
    let Some(board) = a.board else {
        let what = if a.scheduled { "Scheduling a pickup needs" } else { "Add and drop from here need" };
        return Some(format!("{what} an ESPN team."));
    };
    let tomorrow = a.tomorrow.filter(|_| a.after_tip);
    let roster = tomorrow.unwrap_or(board);
    if let Some(out) = a.drop.filter(|out| holds.protected.contains(&out.id)) {
        return Some(protected(&out.name));
    }
    if let Some(p) = holds.pending.iter().find(|p| a.scheduled && p.add.id == a.player.id) {
        return Some(format!("{name} is already scheduled for {}.", holds.day(p)));
    }
    if let Some(out) = a.drop {
        if gone_after(out.id, board, tomorrow) {
            return Some(dropped_already(&out.name));
        }
        if let Some(p) = holds.dropping(out.id) {
            return Some(format!("{} is already being dropped for {} on {}.", out.name, p.add.name, holds.day(p)));
        }
        if holds.lane_holders.contains(&out.id) {
            return Some(LANE_HOLDS.to_string());
        }
        // After today's first tip he leaves tomorrow, so his game tonight doesn't hold the add.
        if !a.scheduled {
            match (roster.players.iter().find(|p| p.player_id == out.id), tomorrow) {
                (None, Some(_)) => return Some(format!("{} isn't on tomorrow's roster.", out.name)),
                (None, None) if !a.after_tip => return Some(format!("{} isn't on today's roster.", out.name)),
                (Some(p), _) if p.locked && !a.after_tip => {
                    return Some(format!("{} is locked until his game ends.", out.name));
                }
                _ => {}
            }
        }
    }
    if !a.scheduled && a.on_waivers {
        return Some(format!("{name} is on waivers."));
    }
    if !a.sample && !board.can_write {
        return Some(write_blocked(board.write_blocked_reason.as_deref()).to_string());
    }
    if roster_room(roster) > 0 {
        return None;
    }
    let Some(out) = a.drop else { return Some("Your roster is full: pick someone to drop.".to_string()) };
    let ir = roster.sport.slots().ir();
    let on_ir = roster.players.iter().any(|p| p.player_id == out.id && p.lineup_slot_id == ir);
    on_ir.then(|| format!("Your roster is full, and dropping {} from IR frees no spot.", out.name))
}
