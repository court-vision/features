//! `pickups`: the pickups scheduled for later days, what became of the last week's, and the adds left.
//! Why one waits or didn't go through is said in the Week desk's words (the app's `lib/pickups.ts`).

use chrono::{DateTime, Datelike, TimeZone, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::read::{who, Read, WeekTag};
use crate::adds::MatchupAdds;
use crate::desk::view::adds;
use crate::week::terminal::{clock, date_label, Who};

/// One pickup as the backend stores it (`ScheduledPickup`).
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "StoredPickup")]
pub struct Pickup {
    pub id: i64,
    pub nba_date: String,
    /// "pending", "executed", "skipped", "failed", "cancelled" or "expired".
    pub status: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    pub add: Player,
    #[serde(default)]
    pub drop: Option<Player>,
    /// When it is first tried, and when a deferred one is tried again.
    pub not_before_at: DateTime<Utc>,
    #[serde(default)]
    pub next_attempt_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub executed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub seated_slot: Option<String>,
    #[serde(default)]
    pub lane_id: Option<i64>,
    /// He is claimed if he is still on waivers on the evening before.
    #[serde(default)]
    pub claim_on_waivers: bool,
}

/// A player of a stored pickup.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "PickupPlayer")]
pub struct Player {
    pub player_id: i64,
    pub name: String,
    #[serde(default)]
    pub team: Option<String>,
    #[serde(default)]
    pub nba_player_id: Option<i64>,
}

/// The pickups scheduled, what became of the last week's, and the adds left.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PickupsRead")]
#[serde(rename_all = "camelCase")]
pub struct Pickups {
    pub week: WeekTag,
    pub adds: Option<MatchupAdds>,
    /// Still to be made, soonest first.
    pub waiting: Vec<Row>,
    /// The last week's, newest first.
    pub done: Vec<Row>,
}

/// A pickup, as the shell prints it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PickupRow")]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: i64,
    /// The day it is for: "Thu 12/24".
    pub day: String,
    pub add: Who,
    pub team: Option<String>,
    pub drop: Option<Who>,
    pub status: String,
    /// When it is tried, or was made, on the reader's clock: "Wed 12/23 7:05P". None once it is due.
    pub at: Option<String>,
    /// Why it waits, where he went, or why it didn't go through.
    pub note: Option<String>,
    /// A stream lane's: the lane made it and cancels it.
    pub lane: bool,
}

pub(super) fn pickups(read: &Read, all: &[Pickup]) -> Pickups {
    let rows =
        |pending: bool| all.iter().filter(|p| (p.status == "pending") == pending).map(|p| row(read, p)).collect();
    Pickups { week: read.week(), adds: adds(read.desk, None), waiting: rows(true), done: rows(false) }
}

fn row(read: &Read, p: &Pickup) -> Row {
    let named = |x: &Player| who(&x.name, x.nba_player_id, x.player_id);
    let now = read.desk.facts.now.and_then(|n| chrono_tz::America::New_York.from_local_datetime(&n).earliest());
    let at = match p.status.as_str() {
        "pending" => Some(p.next_attempt_at.unwrap_or(p.not_before_at)).filter(|t| now.is_none_or(|n| *t > n)),
        _ => p.executed_at,
    };
    Row {
        id: p.id,
        day: date_label(&p.nba_date),
        add: named(&p.add),
        team: p.add.team.clone(),
        drop: p.drop.as_ref().map(named),
        status: p.status.clone(),
        at: at.map(|t| moment(t, read)),
        note: note(p),
        lane: p.lane_id.is_some(),
    }
}

/// "Wed 12/23 7:05P" on the reader's clock.
fn moment(at: DateTime<Utc>, read: &Read) -> String {
    let wall = at.with_timezone(&read.tz);
    format!("{} {}/{} {}", wall.weekday(), wall.month(), wall.day(), clock(wall.time()))
}

fn note(p: &Pickup) -> Option<String> {
    let why = p.reason.as_deref().map(words);
    match p.status.as_str() {
        "pending" => {
            why.map(|w| format!("waiting: {w}")).or_else(|| p.claim_on_waivers.then(|| "claims him off waivers".into()))
        }
        "executed" => {
            let seat = p.seated_slot.as_ref().map_or("on the bench".to_string(), |s| format!("at {s}"));
            match p.reason.as_deref() {
                Some("claim_won") => Some(format!("won on a waiver claim, {seat}")),
                Some("drop_protected") => Some(format!("{seat}, nothing dropped: {}", words("drop_protected"))),
                _ => Some(seat),
            }
        }
        "skipped" => Some(why.unwrap_or_else(|| "nothing to do".into())),
        "failed" => {
            Some(p.detail.clone().filter(|d| !d.is_empty()).or(why).unwrap_or_else(|| "ESPN refused it".into()))
        }
        "expired" => Some(why.unwrap_or_else(|| "that day's games started first".into())),
        _ => None,
    }
}

/// The backend's reason code in words.
fn words(reason: &str) -> String {
    let known = match reason {
        "add_on_waivers" => "he's on waivers",
        "add_locked" => "his game has started",
        "drop_locked" => "the player to drop was locked",
        "drop_missing" => "the player to drop had already left the roster",
        "already_on_roster" => "he was already on your roster",
        "unavailable" => "he was no longer available",
        "roster_full" => "your roster was full",
        "locked_on_day" => "his game had started",
        "deadline" => "that day's games started first",
        "max_attempts" => "too many tries",
        "auth_expired" => "your ESPN connection expired",
        "writer_unavailable" | "provider_error" => "ESPN couldn't be reached",
        "writes_disabled" => "roster changes are paused",
        "espn_rejected" => "ESPN refused it",
        "period_lag" => "ESPN hasn't rolled over to the next day yet",
        "holder_plays_today" => "the player to drop plays first",
        "unverified" => "ESPN hasn't confirmed it yet",
        "team_not_found" => "the team is no longer connected",
        "drop_protected" => "the player to drop is protected",
        "protections_unread" => "your protected players couldn't be read",
        "dime_off" => "Dime is switched off",
        "dime_paused" => "Dime is paused on this team",
        "dime_not_allowed" => "the account no longer has Dime",
        "dime_not_acting" => "daily actions aren't at AI on this team any more",
        "dime_reserve" => "it would have used the add Dime keeps for you",
        "claim_in" => "the claim is in, and ESPN runs it overnight",
        "claim_unseen" => "ESPN hasn't said what became of the claim",
        "claim_lost" => "another team's claim got him",
        "claim_canceled" => "the claim was taken back on ESPN",
        "claim_failed" => "ESPN didn't grant the claim",
        other => return other.replace('_', " "),
    };
    known.to_string()
}
