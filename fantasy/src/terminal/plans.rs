//! The terminal's writes, planned: what `swap`, `start`, `bench`, `drop` and `add` would do on a team's
//! week as ESPN holds it, and the write that makes it. A port of the web pane's `planWrite`
//! (`components/week/terminal-writes.ts`, with the lineup moves of `lib/terminal-writes.ts`), on the
//! Week desk's own rules: a lineup is checked as ESPN checks it (`lineup_rules`), an add or a drop is
//! refused for what the desk refuses it for (`roster_rules`), and what a write does to the week is the
//! desk's projected week with it less the week without it.
//!
//! Three more are the terminal's own: `ir` (an injured player to an IR spot), `auto` (the best lineup
//! for a day, or for every day left, as the desk's autoslot plans it) and `cancel` (a pickup scheduled
//! for a later day, called off).
//!
//! The plan is what the shell prints above `Send to ESPN? [y/N]` (`Plan` in the shell's `data.rs`); the
//! write (`Write`) is what the backend keeps for the send and makes through the Week desk's own write
//! paths. A send plans the same op again on a fresh read and makes the write only when it comes out the
//! same, so a lineup that moved while the question waited sends nothing.

use std::collections::{BTreeMap, HashSet};

use chrono::NaiveDate;
use chrono_tz::Tz;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::macros::{day_label, game_label, MAX_TEAM_NAME};
use crate::adds::matchup_adds;
use crate::desk::autoslot::{whole_lineup, with_lineup};
use crate::desk::check_days;
use crate::desk::choices::{apply, Act, Acted, AddPick, Choices};
use crate::desk::market::FreeAgent;
use crate::desk::state::{anchor, Desk, DeskFacts};
use crate::desk::view::schedulable;
use crate::lineup_rules::{
    can_occupy, is_injured, locked_out, moves, occupants, slot_capacity, stage, targets, validate, Move, Role,
};
use crate::pickup_timing::{claim_timing, pickup_timing};
use crate::roster_rules::{add_refusal, gone_after, write_blocked, Add, Named};
use crate::week::board::{normalize, LineupPlayer, LineupState, Staged};
use crate::week::facts::Facts;
use crate::week::grid::week_roster;
use crate::week::source::{DayKind, SourcePlayer, WeekDay};
use crate::week::terminal::{date_label, shell_players, Who};
use crate::week::BAD;
use crate::Refused;

/// One write asked of a team's week, with the facts the desk reads for it.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "WritePlanRequest")]
pub struct PlanRequest {
    /// The team's week, as `/v1/week` takes it.
    pub week: Facts,
    /// The stream lanes, pickups still to be made, protections and add limits a write is checked
    /// against, and the pool's teams' games.
    #[serde(default)]
    pub desk: DeskFacts,
    /// The free agents the market's search lists for the week: an `add` names one of them.
    #[serde(default)]
    pub pool: Vec<FreeAgent>,
    /// The write, and where it was typed.
    pub ask: PlanAsk,
}

/// The write that was typed, and where.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[schemars(rename = "WriteAsk")]
pub struct PlanAsk {
    /// The team's name, as the plan prints it.
    pub team: String,
    /// The day the prompt is in, by index; none: today (a lineup write) or now (an add or a drop).
    #[serde(default)]
    pub day: Option<usize>,
    pub op: PlanOp,
    /// The reader's IANA zone, for tip times; ET when none or unknown.
    #[serde(default)]
    pub tz: Option<String>,
    /// `auto` on today: today's lineup as the lineup editor fills it, which knows ESPN's locks and
    /// Dime's pins; the slot of each player it moves.
    #[serde(default)]
    pub today: Option<Vec<(i64, i64)>>,
}

/// A write, its players by ESPN id.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(rename = "WriteOp")]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PlanOp {
    /// Each takes the other's spot.
    Swap { a: i64, b: i64 },
    /// Into the first open spot he can play, or in place of a starter with no game.
    Start { p: i64 },
    /// To the bench.
    Bench { p: i64 },
    /// Off the roster, now.
    Drop { p: i64 },
    /// A free agent picked up, into an open spot (`drop` none) or in place of one of yours; on a later
    /// day the prompt is in, a pickup scheduled for that day.
    Add {
        fa: i64,
        #[serde(default)]
        drop: Option<i64>,
        /// Scheduled, he stays on the bench of a full lineup, where he would start over a starter with no
        /// game.
        #[serde(default)]
        bench: bool,
        /// Claim him off waivers: the pickup is for the day they end, whatever day was asked. None from a
        /// client too old to ask for it, which isn't told that it could.
        #[serde(default)]
        claim: Option<bool>,
    },
    /// An injured player to an IR spot.
    Ir { p: i64 },
    /// The best lineup for the day, or for every day left in the week.
    Auto {
        #[serde(default)]
        week: bool,
    },
    /// A pickup scheduled for a later day, called off.
    Cancel { pickup: i64 },
    /// Each `[player, slot]` into that slot on the day, as one lineup write: a lineup Dime proposed
    /// (a chip), checked as ESPN checks any lineup.
    Set { moves: Vec<[i64; 2]> },
}

/// What a write will do and the write that makes it: `plan` with `write`, or `error` alone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "WritePlanAnswer")]
pub struct PlanAnswer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Box<Plan>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write: Option<Write>,
    /// Why it can't be made, for the person who typed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What a write will do, as the shell prints it. Its `id`, which names the kept plan to its send, is the
/// backend's to give.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "WritePlan")]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// `lineup`, `add`, `drop` or `cancel`.
    pub kind: String,
    pub team: String,
    /// "Tue 12/22": the lineup's day, or the day a pickup is scheduled for.
    pub day: Option<String>,
    pub moves: Vec<PlanMove>,
    /// The lineups of a plan for several days, soonest first; `day` and `moves` are a single day's.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<PlanDay>,
    /// The days after it that ESPN carries the lineup into ("Wed–Sun").
    pub carries: Option<String>,
    pub add: Option<PlanPlayer>,
    /// The free agent's games from the day he counts (`lands`).
    pub games: Option<i64>,
    /// The day he counts from ("Wed"); "then" for a day the week doesn't name.
    pub lands: Option<String>,
    pub drop: Option<PlanPlayer>,
    /// "Made now, counts today".
    pub timing: Option<String>,
    /// The day a drop made after today's first tip leaves the roster.
    pub leaves: Option<String>,
    /// Scheduled for a later day, not made now.
    pub scheduled: bool,
    /// The lineup is full on a scheduled pickup's day, and he can start all the same; `benched` says
    /// whether he does.
    pub choice: bool,
    /// The starter with no game who sits if he starts; none when others only shift to make room.
    pub over: Option<PlanPlayer>,
    /// He joins the bench on his day, and nobody sits for him.
    pub benched: bool,
    /// He is on waivers, and a scheduled pickup can claim him.
    pub claim: Option<PlanClaim>,
    /// What it does to the week, as projected.
    pub gain: Option<f64>,
    /// Adds left this matchup before this one.
    pub adds_left: Option<i64>,
}

/// The waiver claim a scheduled pickup can put in.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "WritePlanClaim")]
pub struct PlanClaim {
    /// The day his waivers end, "Thu 12/24". ESPN runs the claims early that day.
    pub until: String,
    /// The pickup claims him. If not, it waits for him to clear, and a team that claims him gets him first.
    pub on: bool,
}

/// One day's lineup in a plan for several.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "WritePlanDay")]
pub struct PlanDay {
    /// "Tue 12/22"
    pub day: String,
    pub moves: Vec<PlanMove>,
}

/// A player in a plan.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "WritePlanPlayer")]
#[serde(rename_all = "camelCase")]
pub struct PlanPlayer {
    pub who: Who,
    /// "SAS", "PF/C · SAS".
    pub team: Option<String>,
    /// His rest-of-season value a game (none: his average stands in).
    pub ros: Option<f64>,
    pub avg: Option<f64>,
}

/// One move of a lineup plan.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "WritePlanMove")]
#[serde(rename_all = "camelCase")]
pub struct PlanMove {
    pub who: Who,
    /// "start", "bench" or "move".
    pub role: String,
    pub from: String,
    pub to: String,
    /// "@LAL 7:30P".
    pub game: Option<String>,
    /// "out", "day to day".
    pub status: Option<String>,
    pub proj: Option<f64>,
    pub has_game: bool,
}

/// The write that makes a plan, as the backend's write paths take it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PlannedWrite")]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Write {
    /// Lineup moves on one ESPN day (`LineupEditorService.apply_manual`).
    Lineup { day: usize, scoring_period_id: i64, roster_version: String, moves: Vec<Move> },
    /// Several days' lineups, made in turn, soonest first: ESPN carries each into the days after it.
    #[schemars(extend("x-readers-first" = true))]
    Lineups { days: Vec<DayLineup> },
    /// An add, a drop or both, made now on today's board (`RosterTransactionService.apply`).
    Transact { add: Option<i64>, drop: Option<i64>, scoring_period_id: i64, roster_version: String },
    /// A pickup for a later day, made before that day's games (`ScheduledPickupService.schedule`).
    /// `start_over_idle`: on a full lineup he starts over a starter with no game, which the plan has to have
    /// said (`Plan::choice`). `claim_on_waivers`: it puts in a waiver claim, which the plan has to have said
    /// (`Plan::claim`).
    Schedule {
        add: i64,
        drop: Option<i64>,
        day: usize,
        scoring_period_id: i64,
        start_over_idle: bool,
        claim_on_waivers: bool,
    },
    /// A pickup still to be made, called off (`ScheduledPickupService.cancel`).
    #[schemars(extend("x-readers-first" = true))]
    Cancel { pickup: i64 },
}

/// A day's whole lineup.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "PlannedDayLineup")]
pub struct DayLineup {
    pub day: usize,
    pub scoring_period_id: i64,
    /// Every player's slot, so what is sent is the plan whatever an earlier day's write carried in.
    pub lineup: Vec<(i64, i64)>,
    /// Its moves from the lineup it will find, as the plan prints them.
    pub moves: Vec<Move>,
}

/// What the write would do. An ask that names a day the week doesn't have is refused (`WEEK_BAD_ASK`),
/// and a team name longer than any league's (`WEEK_BAD_REQUEST`).
pub fn answer(req: &PlanRequest) -> Result<PlanAnswer, Refused> {
    check_days(&req.week, req.ask.day)?;
    if req.ask.team.chars().count() > MAX_TEAM_NAME {
        return Err(Refused::new(BAD, format!("a team name over {MAX_TEAM_NAME} letters")));
    }
    let held = held_leaving(&req.week);
    let desk = Desk::new(&held, &req.desk, Choices::default());
    let planner = Planner::new(&desk, &held, req);
    Ok(match planner.plan() {
        Ok((plan, write)) => PlanAnswer { plan: Some(Box::new(plan)), write: Some(write), error: None },
        Err(error) => PlanAnswer { error: Some(error), ..PlanAnswer::default() },
    })
}

type Planned = Result<(Plan, Write), String>;

struct Planner<'d, 'a> {
    desk: &'d Desk<'a>,
    week: &'a Facts,
    pool: &'a [FreeAgent],
    ask: &'a PlanAsk,
    tz: Tz,
    /// The projected week as ESPN holds it.
    now: f64,
}

impl<'d, 'a> Planner<'d, 'a> {
    fn new(desk: &'d Desk<'a>, week: &'a Facts, req: &'a PlanRequest) -> Self {
        let PlanRequest { pool, ask, .. } = req;
        let tz = ask.tz.as_deref().and_then(|t| t.parse().ok()).unwrap_or(chrono_tz::America::New_York);
        Planner { desk, week, pool, ask, tz, now: desk.finish_with(&[]).week }
    }

    fn plan(&self) -> Planned {
        match &self.ask.op {
            &PlanOp::Swap { a, b } => self.lineup(|board| plan_swap(board, &self.named(a), &self.named(b))),
            &PlanOp::Start { p } => self.lineup(|board| plan_start(board, &self.named(p))),
            &PlanOp::Bench { p } => self.lineup(|board| plan_bench(board, &self.named(p))),
            &PlanOp::Add { fa, drop, bench, claim } => self.add(fa, drop, bench, claim),
            &PlanOp::Drop { p } => self.drop(p),
            PlanOp::Set { moves } => self.lineup(|board| plan_set(board, moves, |id| self.named(id))),
            &PlanOp::Ir { p } => self.lineup(|board| plan_ir(board, &self.named(p))),
            &PlanOp::Auto { week: true } => self.auto_week(),
            &PlanOp::Auto { week: false } => self.auto_day(),
            &PlanOp::Cancel { pickup } => self.cancel(pickup),
        }
    }

    /// A player the shell named by ESPN id: yours, theirs or the market's, as the week knows him.
    fn named(&self, id: i64) -> Named {
        let shell = shell_players(&self.desk.source).into_iter().find(|p| p.espn_id == Some(id)).map(|p| p.name);
        let market = || self.pool.iter().find(|f| f.player_id == id).map(|f| f.name.clone());
        Named { id, name: shell.or_else(market).unwrap_or_else(|| format!("#{id}")) }
    }

    fn base(&self, kind: &str) -> Plan {
        Plan { kind: kind.into(), team: self.ask.team.clone(), ..Plan::default() }
    }

    // ---- swap, start, bench ----

    fn lineup(&self, op: impl Fn(&LineupState) -> LineupPlan) -> Planned {
        let desk = self.desk;
        let d = self.lineup_day()?;
        let (label, date, board) = self.open_board(d)?;
        if let Some(why) = self.named_in_op().into_iter().find_map(|id| dropped_already(desk, d, id)) {
            return Err(why);
        }
        let (staged, moved) = op(board)?;
        // Held where ESPN has him, so no plan moves him; this only guards that.
        if let Some(why) = moved.iter().find_map(|m| dropped_already(desk, d, m.player_id)) {
            return Err(why);
        }
        if let Some(why) = desk.ir_waits(d, &moved) {
            return Err(why);
        }
        let (Some(scoring_period_id), Some(roster_version)) = (board.scoring_period_id, board.roster_version.clone())
        else {
            return Err(write_blocked(Some("no_scoring_period")).into());
        };
        // ESPN carries a day's lineup into the days after it, until one has its own edit.
        let after = &desk.source.days[d + 1..];
        let carries = after.first().map(|first| match after.last().filter(|_| after.len() > 1) {
            Some(last) => format!("{}–{}", first.dow, last.dow),
            None => first.dow.clone(),
        });
        let plan_moves = moved.iter().map(|m| self.plan_move(board, m, date)).collect();
        let gain = desk.week_with_day(d, &staged, &HashSet::new()) - self.now;
        let plan = Plan { day: Some(label), moves: plan_moves, carries, gain: Some(gain), ..self.base("lineup") };
        Ok((plan, Write::Lineup { day: d, scoring_period_id, roster_version, moves: moved }))
    }

    /// The players a lineup op names.
    fn named_in_op(&self) -> Vec<i64> {
        match &self.ask.op {
            &PlanOp::Swap { a, b } => vec![a, b],
            &PlanOp::Start { p } | &PlanOp::Bench { p } | &PlanOp::Ir { p } => vec![p],
            PlanOp::Set { moves } => moves.iter().map(|&[player, _]| player).collect(),
            _ => Vec::new(),
        }
    }

    /// The day a lineup write is for: the prompt's, else today.
    fn lineup_day(&self) -> Result<usize, String> {
        self.ask.day.or(self.desk.today).ok_or_else(|| "today isn't in this week: cd into one of its days".into())
    }

    /// A day still to play whose lineup can be written: its label, its date and its board on ESPN.
    fn open_board(&self, d: usize) -> Result<(String, &str, &LineupState), String> {
        let desk = self.desk;
        let Some(wd) = desk.source.days.get(d) else { return Err("that day isn't in this week".into()) };
        let label = day_label(desk, d);
        if wd.kind == DayKind::Past {
            return Err(format!("{label} has been played"));
        }
        let Some(board) = desk.raw.get(d).and_then(Option::as_ref) else {
            return Err(format!("{label}'s lineup can't be read from ESPN"));
        };
        if !desk.facts.sample && !board.can_write {
            return Err(write_blocked(board.write_blocked_reason.as_deref()).into());
        }
        Ok((label, &wd.date, board))
    }

    // ---- auto ----

    /// The day's best lineup, as the desk's autoslot plans it.
    fn auto_day(&self) -> Planned {
        let d = self.lineup_day()?;
        let label = self.open_board(d)?.0;
        let best = self.autoslot(&[d])?;
        let (mut plan, write) = self.lineup(|board| match best.choices.staged.get(&d) {
            Some(staged) => checked(board, normalize(board, staged)),
            None => Err(format!("{label}'s best lineup is in already")),
        })?;
        if plan.gain.is_some_and(|g| g < -0.05) {
            plan.timing = Some("The days after it do worse with this lineup: auto week sets them too".into());
        }
        Ok((plan, write))
    }

    /// The best lineup for every day left, each worked out on the lineup the days before it leave.
    fn auto_week(&self) -> Planned {
        let days: Vec<usize> =
            self.desk.source.days.iter().enumerate().filter(|(_, d)| d.kind != DayKind::Past).map(|(i, _)| i).collect();
        let mut boards = BTreeMap::new();
        for &d in &days {
            boards.insert(d, self.open_board(d)?);
        }
        if boards.is_empty() {
            return Err("every day of this week has been played".into());
        }
        let best = Desk::new(self.week, self.desk.facts, self.autoslot(&days)?.choices);
        let (mut printed, mut writes) = (Vec::new(), Vec::new());
        for (d, (label, date, board)) in boards {
            let moves = best.day_moves(d);
            let Some(before) = best.before(d).filter(|_| !moves.is_empty()) else { continue };
            // Each move starts where the send will find him, an earlier day's lineup carried in.
            let found = with_lineup(board, Some(before));
            let lineup = whole_lineup(board, best.staging(d));
            if let Some(e) = validate(&found, &lineup).into_iter().next() {
                return Err(format!("{label}: {}", e.message));
            }
            let Some(scoring_period_id) = board.scoring_period_id else {
                return Err(write_blocked(Some("no_scoring_period")).into());
            };
            printed
                .push(PlanDay { day: label, moves: moves.iter().map(|m| self.plan_move(&found, m, date)).collect() });
            writes.push(DayLineup { day: d, scoring_period_id, lineup: lineup.into_iter().collect(), moves });
        }
        if writes.is_empty() {
            return Err("your best lineup is in already for every day left".into());
        }
        let gain = best.finish_with(&[]).week - self.now;
        let plan = Plan { days: printed, gain: Some(gain), ..self.base("lineup") };
        Ok((plan, Write::Lineups { days: writes }))
    }

    /// The desk's autoslot on these days, with nothing else staged.
    fn autoslot(&self, days: &[usize]) -> Result<Acted, String> {
        if self.desk.today.is_some_and(|t| days.contains(&t)) && self.ask.today.is_none() {
            return Err("today's best lineup couldn't be worked out: try again".into());
        }
        Ok(apply(self.desk, &Act::Autoslot { days: days.to_vec(), today: self.ask.today.clone() }))
    }

    fn plan_move(&self, board: &LineupState, m: &Move, date: &str) -> PlanMove {
        let p = board.players.iter().find(|y| y.player_id == m.player_id);
        let slots = board.sport.slots();
        let role = match m.role(board.sport) {
            Role::Start => "start",
            Role::Bench => "bench",
            Role::Shift => "move",
        };
        let status = p
            .and_then(|p| p.injury_status.as_deref())
            .filter(|s| !s.is_empty() && *s != "ACTIVE")
            .map(|s| s.to_lowercase().replace('_', " "));
        PlanMove {
            who: Who {
                name: p.map_or_else(|| format!("#{}", m.player_id), |p| p.name.clone()),
                nba_id: p.and_then(|p| p.nba_player_id),
                espn_id: Some(m.player_id),
            },
            role: role.into(),
            from: slots.name(m.from_slot_id),
            to: slots.name(m.to_slot_id),
            game: p.map(|p| game_label(p, date, self.tz)).filter(|g| !g.is_empty()),
            status,
            proj: p.map(|p| p.live_night.unwrap_or(p.avg_points)),
            has_game: p.is_some_and(|p| p.has_game_today),
        }
    }

    // ---- add and drop ----

    fn add(&self, fa: i64, drop: Option<i64>, bench: bool, claim: Option<bool>) -> Planned {
        let desk = self.desk;
        let Some(f) = self.pool.iter().find(|f| f.player_id == fa) else {
            return Err(format!("{} isn't among the free agents read for this team", self.named(fa).name));
        };
        let roster = week_roster(&desk.source);
        let out = match drop {
            None => None,
            Some(id) => {
                let named = self.named(id);
                if !roster.iter().any(|p| p.id == id) {
                    return Err(format!("{} isn't on your roster", named.name));
                }
                Some(named)
            }
        };
        let claimable = self.claim_day(f);
        let claiming = claim == Some(true);
        // On a later day the prompt is in, it waits for that day; on the week or today it is made now. A claim
        // is for the day his waivers end.
        let from = if claiming { Some(claimable.clone()?) } else { self.ask.day.filter(|&d| schedulable(desk, d)) };
        if let (None, Some(false), Ok(day)) = (from, claim, &claimable) {
            return Err(format!("{} is on waivers until {}: add --claim claims him", f.name, day_label(desk, *day)));
        }
        let player = Named { id: f.player_id, name: f.name.clone() };
        let refusal = add_refusal(
            &Add {
                player: &player,
                on_waivers: f.acquisition_status.as_deref() == Some("waivers"),
                drop: out.as_ref(),
                board: desk.espn_today(),
                scheduled: from.is_some(),
                after_tip: desk.adds_from.is_some(),
                tomorrow: desk.tomorrow(),
                sample: desk.facts.sample,
            },
            &desk.holds(),
        );
        if let Some(why) = refusal {
            return Err(why);
        }
        let days = &desk.source.days;
        let lands = from.or(desk.adds_from);
        let lands_dow = lands.and_then(|l| days.get(l)).map(|d| d.dow.clone());
        let leaving = out.as_ref().and_then(|o| roster.iter().copied().find(|p| p.id == o.id));
        let timing = match from {
            Some(day) => {
                let made = pickup_timing(days, &desk.boards, day, desk.source.today_index, desk.adds_from);
                if claiming {
                    claim_timing(&made, day, &days[day].dow)
                } else {
                    made
                }
            }
            None if desk.adds_from.is_some() => format!(
                "Made now, counts from {}: today's games have started",
                lands_dow.as_deref().unwrap_or("next week")
            ),
            None => "Made now, counts today".into(),
        };
        let games = match lands {
            None => f.games_remaining,
            Some(l) => f.game_days.iter().filter(|&&g| g >= l).count() as i64,
        };
        let pending: Vec<NaiveDate> = desk.facts.pickups.iter().map(|p| p.date).collect();
        let adds_left = desk.facts.adds.as_ref().and_then(|limits| matchup_adds(limits, &pending, &[]).left);
        let slots = desk.source.sport.slots();
        let pos: Vec<&str> = f.valid_positions.iter().map(String::as_str).filter(|p| slots.is_position(p)).collect();
        let team =
            [pos.join("/"), f.team.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let pick = AddPick { player: f.player_id, drop, from, bench, took: None };
        let gain = desk.finish_with(&[desk.picked(f, pick)]).week - self.now;
        let seat = desk.seated(f, pick);
        let sits = seat.over.and_then(|id| roster.iter().copied().find(|p| p.id == id));
        let plan = Plan {
            day: from.map(|d| day_label(desk, d)),
            scheduled: from.is_some(),
            choice: seat.choice,
            over: sits.map(plan_player),
            benched: seat.benched,
            claim: from.and(claimable.ok()).map(|until| PlanClaim { until: day_label(desk, until), on: claiming }),
            add: Some(PlanPlayer {
                who: Who { name: f.name.clone(), nba_id: f.nba_player_id, espn_id: Some(f.player_id) },
                team: (!team.is_empty()).then_some(team),
                ros: None,
                avg: None,
            }),
            games: Some(games),
            lands: lands.map(|_| lands_dow.unwrap_or_else(|| "then".into())),
            drop: leaving.map(plan_player),
            timing: Some(timing),
            gain: Some(gain),
            adds_left,
            ..self.base("add")
        };
        let write = match from {
            Some(day) => {
                let Some(scoring_period_id) = period_of(desk, day) else {
                    return Err(write_blocked(Some("no_scoring_period")).into());
                };
                Write::Schedule {
                    add: f.player_id,
                    drop,
                    day,
                    scoring_period_id,
                    start_over_idle: seat.choice && !bench,
                    claim_on_waivers: claiming,
                }
            }
            None => self.made_now(Some(f.player_id), drop)?,
        };
        Ok((plan, write))
    }

    /// The day a claim on him is for: the one his waivers end on, since ESPN runs the claims as it begins. Also
    /// when an add made now would land on it, which he can't be. The sentence says why he can't be claimed.
    fn claim_day(&self, f: &FreeAgent) -> Result<usize, String> {
        let desk = self.desk;
        if f.acquisition_status.as_deref() != Some("waivers") {
            return Err(format!("{} isn't on waivers: add him without --claim", f.name));
        }
        // A bid is an amount, which nobody was asked for.
        match desk.facts.adds.as_ref().and_then(|a| a.bids) {
            Some(false) => {}
            Some(true) => return Err("this league bids for players on waivers, which Court Vision can't do yet".into()),
            None => {
                return Err(match desk.espn_today() {
                    Some(board) if !board.can_write => write_blocked(board.write_blocked_reason.as_deref()).into(),
                    Some(_) => "your league's waiver rules couldn't be read just now: try again".into(),
                    None => "a waiver claim needs an ESPN team".into(),
                })
            }
        }
        let Some(until) = f.waivers_until.map(|d| d.to_string()) else {
            return Err(format!("ESPN doesn't say when {}'s waivers end", f.name));
        };
        let ahead = |d: &WeekDay| d.date == until && d.kind == DayKind::Future;
        let day = desk.source.days.iter().position(ahead).filter(|&d| period_of(desk, d).is_some());
        day.ok_or_else(|| {
            format!("{}'s waivers end {}, which isn't a day left in this week", f.name, date_label(&until))
        })
    }

    fn drop(&self, p: i64) -> Planned {
        let desk = self.desk;
        let Some(leaving) = week_roster(&desk.source).into_iter().find(|r| r.id == p) else {
            return Err(format!("{} isn't on your roster", self.named(p).name));
        };
        if let Some(why) = desk.drop_refusal(leaving.id) {
            return Err(why);
        }
        let gone = |from: usize| desk.week_with(&[desk.leave(leaving.id, from)], &BTreeMap::new(), &[]) - self.now;
        let leaves =
            desk.adds_from.map(|d| desk.source.days.get(d).map_or_else(|| "next week".into(), |x| x.dow.clone()));
        let plan = Plan {
            drop: Some(plan_player(leaving)),
            leaves,
            gain: Some(desk.drops_from.map_or(0.0, gone)),
            ..self.base("drop")
        };
        Ok((plan, self.made_now(None, Some(leaving.id))?))
    }

    // ---- cancel ----

    /// A pickup still to be made, called off. A stream lane's is the lane's to call off.
    fn cancel(&self, id: i64) -> Planned {
        let desk = self.desk;
        let Some(p) = desk.facts.pickups.iter().find(|p| p.id == Some(id)) else {
            return Err("that pickup isn't waiting any more: pickups lists the ones that are".into());
        };
        if p.lane {
            return Err(format!("a stream lane made the pickup of {}: stop the lane on the Week desk", p.add.name));
        }
        let leaving = p.drop.and_then(|d| week_roster(&desk.source).into_iter().find(|r| r.id == d));
        let named = |n: &Named| PlanPlayer {
            who: Who { name: n.name.clone(), nba_id: None, espn_id: Some(n.id) },
            team: None,
            ros: None,
            avg: None,
        };
        let plan = Plan {
            day: Some(date_label(&p.date.to_string())),
            add: Some(named(&p.add)),
            drop: leaving.map(plan_player),
            ..self.base("cancel")
        };
        Ok((plan, Write::Cancel { pickup: id }))
    }

    /// An add or a drop made now, on today's board as ESPN holds it.
    fn made_now(&self, add: Option<i64>, drop: Option<i64>) -> Result<Write, String> {
        let Some(today) = self.desk.espn_today() else { return Err("today's lineup can't be read from ESPN".into()) };
        let (Some(scoring_period_id), Some(roster_version)) = (today.scoring_period_id, today.roster_version.clone())
        else {
            return Err(write_blocked(Some("no_scoring_period")).into());
        };
        Ok(Write::Transact { add, drop, scoring_period_id, roster_version })
    }
}

/// A roster player in a plan: his rest-of-season value a game, or his average.
fn plan_player(p: &SourcePlayer) -> PlanPlayer {
    PlanPlayer {
        who: Who { name: p.name.clone(), nba_id: p.nba_id, espn_id: Some(p.id) },
        team: Some(p.team.clone()),
        ros: p.season,
        avg: Some(p.avg),
    }
}

/// The week with each player a move already made drops held where ESPN has him today, his last day
/// (`gone_after`): locked, so no plan, the best lineup included, moves him. Only today's board can
/// hold such a player: ESPN makes every other move at once.
fn held_leaving(week: &Facts) -> Facts {
    let mut held = week.clone();
    let Some(today) = week.today_day else { return held };
    let Some(boards) = held.boards.as_mut() else { return held };
    let next = boards.get(today + 1).cloned().flatten();
    if let Some(Some(board)) = boards.get_mut(today) {
        let gone: Vec<i64> =
            board.players.iter().map(|p| p.player_id).filter(|&id| gone_after(id, board, next.as_ref())).collect();
        board.players.iter_mut().filter(|p| gone.contains(&p.player_id)).for_each(|p| p.locked = true);
    }
    held
}

/// Why a player can't be moved on day `d`: a move already made drops him from the next day.
fn dropped_already(desk: &Desk, d: usize, id: i64) -> Option<String> {
    (desk.today == Some(d)).then_some(())?;
    let board = desk.raw.get(d)?.as_ref()?;
    gone_after(id, board, desk.raw.get(d + 1)?.as_ref()).then_some(())?;
    let name = board.players.iter().find(|p| p.player_id == id).map_or_else(|| format!("#{id}"), |p| p.name.clone());
    let next = &desk.source.days.get(d + 1)?.dow;
    Some(format!(
        "{name} is dropped already: a move made earlier takes him off your roster from {next}, so ESPN won't move him on {}",
        day_label(desk, d)
    ))
}

/// ESPN's number for a day of the week: today's board's, counted on by the lineups between them (a day
/// each in basketball, a week in football).
fn period_of(desk: &Desk, day: usize) -> Option<i64> {
    let anchor = anchor(desk.raw, desk.today)?;
    let (period, from) = (anchor.scoring_period_id?, anchor.nba_date.as_deref()?.parse::<NaiveDate>().ok()?);
    let to = desk.source.days.get(day)?.date.parse::<NaiveDate>().ok()?;
    Some(period + anchor.sport.periods_between(from, to))
}

// ---------------------------------------------------------------------------
// The lineup moves of `swap`, `start` and `bench` on a day's board (`lib/terminal-writes.ts`)
// ---------------------------------------------------------------------------

/// What a lineup command moves on the day: the staging and the moves it sends, or why it can't.
type LineupPlan = Result<(Staged, Vec<Move>), String>;

fn checked(board: &LineupState, staged: Staged) -> LineupPlan {
    if let Some(e) = validate(board, &staged).into_iter().next() {
        return Err(e.message);
    }
    let moved = moves(board, &staged);
    if moved.is_empty() {
        return Err("nothing to change".into());
    }
    Ok((staged, moved))
}

fn on_board<'b>(board: &'b LineupState, p: &Named) -> Result<&'b LineupPlayer, String> {
    board.players.iter().find(|x| x.player_id == p.id).ok_or_else(|| format!("{} isn't on that day's roster", p.name))
}

/// `swap a b`: each takes the other's spot.
fn plan_swap(board: &LineupState, a: &Named, b: &Named) -> LineupPlan {
    let pa = on_board(board, a)?;
    let pb = on_board(board, b)?;
    if pa.player_id == pb.player_id {
        return Err("name two different players".into());
    }
    if pa.lineup_slot_id == pb.lineup_slot_id {
        let at = board.sport.slots().name(pa.lineup_slot_id);
        return Err(format!("{} and {} are both at {at}: nothing to swap", pa.name, pb.name));
    }
    checked(board, Staged::from([(pa.player_id, pb.lineup_slot_id), (pb.player_id, pa.lineup_slot_id)]))
}

/// A lineup Dime proposed: each player into his slot. A player no longer on the day's board, or a
/// lineup ESPN already shows, is refused; the rest is ESPN's own check of the day's lineup.
fn plan_set(board: &LineupState, wanted: &[[i64; 2]], named: impl Fn(i64) -> Named) -> LineupPlan {
    if wanted.is_empty() {
        return Err("name a move".into());
    }
    let mut staged = Staged::new();
    for &[player, slot] in wanted {
        let p = on_board(board, &named(player))?;
        if staged.insert(p.player_id, slot).is_some() {
            return Err(format!("{} is moved twice", p.name));
        }
    }
    if moves(board, &staged).is_empty() {
        return Err("ESPN already shows this lineup: nothing to change".into());
    }
    checked(board, staged)
}

/// `bench p`: to the bench.
fn plan_bench(board: &LineupState, p: &Named) -> LineupPlan {
    let lp = on_board(board, p)?;
    let bench = board.sport.slots().bench();
    if lp.lineup_slot_id == bench {
        return Err(format!("{} is on the bench already", lp.name));
    }
    checked(board, Staged::from([(lp.player_id, bench)]))
}

/// `ir p`: to an IR spot, which only a player ESPN lists as out may take.
fn plan_ir(board: &LineupState, p: &Named) -> LineupPlan {
    let lp = on_board(board, p)?;
    let ir = board.sport.slots().ir();
    let last = |name: &str| name.split(' ').next_back().unwrap_or_default().to_lowercase();
    let short = last(&lp.name);
    if lp.lineup_slot_id == ir {
        return Err(format!("{} is on IR already: start {short} or bench {short} brings him back", lp.name));
    }
    let staged = Staged::from([(lp.player_id, ir)]);
    let holders = occupants(board, &Staged::new(), ir);
    // His own refusals (healthy, locked) come before the spot's.
    let allowed = can_occupy(board, lp, ir) && !locked_out(board, lp, ir);
    if allowed && !holders.is_empty() && holders.len() as i64 >= slot_capacity(board, ir) {
        let names: Vec<&str> = holders.iter().map(|h| h.name.as_str()).collect();
        let back = lp.lineup_slot_id;
        let trades = |h: &&&LineupPlayer| can_occupy(board, h, back) && !locked_out(board, h, back);
        let way = match holders.iter().find(trades) {
            Some(h) => format!("swap {short} {} trades their spots", last(&h.name)),
            None => format!("bench {} first, if your roster has room for him", last(&holders[0].name)),
        };
        return Err(format!("IR is full ({}): {way}", names.join(", ")));
    }
    checked(board, staged)
}

/// `start p`: into the first open spot he can play (PG before G before UT), or else in place of a
/// starter with no game that day. A starter who plays stays: that's a `swap` to choose.
fn plan_start(board: &LineupState, p: &Named) -> LineupPlan {
    let lp = on_board(board, p)?;
    let slots = board.sport.slots();
    if slots.is_active(lp.lineup_slot_id) {
        return Err(format!("{} starts at {} already", lp.name, slots.name(lp.lineup_slot_id)));
    }
    if lp.locked {
        return Err(format!("{} is locked{}", lp.name, if lp.game_started { " (game started)" } else { "" }));
    }
    let none = Staged::new();
    let open: Vec<i64> = targets(board, &none, lp.player_id).into_iter().filter(|&s| slots.is_active(s)).collect();
    // Each candidate is checked as ESPN would (a full roster can't take an IR player into an open spot,
    // say); one that fails gives way to the next, and the first reason is kept for the end.
    let mut refusals: Vec<String> = Vec::new();
    let mut tried = |staged: Staged| match checked(board, staged) {
        Ok(plan) => Some(plan),
        Err(why) => {
            refusals.push(why);
            None
        }
    };
    for &slot in &open {
        if occupants(board, &none, slot).len() as i64 >= slot_capacity(board, slot) {
            continue;
        }
        if let Some(plan) = tried(stage(board, &none, lp.player_id, slot)) {
            return Ok(plan);
        }
    }
    // A full slot: a starter there with no game, or ruled out of it, makes way (and takes his spot).
    for &slot in &open {
        for o in occupants(board, &none, slot) {
            let ruled_out = o.injury_status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("OUT"));
            let idle = !o.locked && (!o.has_game_today || ruled_out);
            if !idle || (lp.lineup_slot_id == slots.ir() && !is_injured(o)) {
                continue;
            }
            if let Some(plan) = tried(Staged::from([(lp.player_id, slot), (o.player_id, lp.lineup_slot_id)])) {
                return Ok(plan);
            }
        }
    }
    if let Some(first) = refusals.into_iter().next() {
        return Err(first);
    }
    let last = lp.name.split(' ').next_back().unwrap_or("").to_lowercase();
    Err(format!("no open spot {} can play, and every starter there plays tonight: swap {last} <starter>", lp.name))
}
