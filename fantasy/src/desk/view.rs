//! The Week desk as it is drawn, in one answer: the week with everything staged on it, and what each
//! move left to make would do.
//!
//! The browser sends the user's choices, the press that changed something (`choices::Act`) and what they
//! are looking at (`Look`). It gets the new choices back with the week they make, every move of every day
//! still open with its gain (so a drag shows its answer with no wait), why a player can't be dropped or
//! streamed, and the tray. It draws them and works nothing out.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{NaiveDate, NaiveDateTime};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Source;

use super::check_days;
use super::choices::{apply, Act, Acted, AddPick, Choices};
use super::duel::{duel_days, week_bars, week_summary, DuelDay, StatBar, WeekSummary};
use super::lanes::{lane_cells, lane_stretches, projected_player, room_refusal, LaneCell};
use super::market::FreeAgent;
use super::race::{race, Race};
use super::state::{anchor, Desk, DeskFacts};
use super::today::stage_all;
use crate::adds::{matchup_adds, MatchupAdds};
use crate::lineup_rules::{self, can_occupy, locked_out, occupants, slot_capacity, stage_moves, validate, Role};
use crate::pickup_timing::{first_tip, pickup_timing};
use crate::roster_rules::{add_refusal, unstage_from, write_blocked, Add, Named};
use crate::week::board::{slot_of, LineupPlayer, LineupState, Staged};
use crate::week::expected::{CategoryFinish, Expected};
use crate::week::facts::Facts;
use crate::week::grid::{round1, week_roster, Incoming, Leave, Mode, WeekGrid};
use crate::week::source::{DayGame, DayKind, PerSide, SourcePlayer, WeekSource};
use crate::week::worth::DayWorth;
use crate::Refused;

/// One press on the Week desk: what the backend read, what is staged so far, and what to change.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DeskRequest {
    pub week: Facts,
    pub desk: DeskFacts,
    pub choices: Choices,
    pub act: Option<Act>,
    pub look: Look,
}

/// What the user is looking at: it changes what is previewed, never what is staged.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[schemars(rename = "DeskLook")]
#[serde(default)]
pub struct Look {
    /// The free agent under the pointer, previewed over the one kept in the tray.
    pub add: Option<AddPick>,
    /// The stream lane whose plan is previewed, with no free agent.
    pub lane: Option<i64>,
    /// The matchup view is open.
    pub matchup: bool,
    /// A free agent whose stats are open, laid out over the week's days.
    pub stats: Option<i64>,
}

/// The Week desk after the press.
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeskView {
    /// The choices after the act, for the browser to keep and send with the next ask.
    pub choices: Choices,
    /// The days autoslot changed: none, and there was nothing to change.
    pub changed: Vec<usize>,
    pub source: WeekSource,
    /// The week on screen, its preview included, and the free agents that preview seats.
    pub grid: WeekGrid,
    pub previewed: Vec<SourcePlayer>,
    pub stats: Option<SourcePlayer>,
    pub gains: Gains,
    /// The first day an add made now counts, once that is no longer today.
    pub adds_from: Option<usize>,
    /// Today's first tip, Eastern: past it, the desk asks again.
    pub first_tip: Option<NaiveDateTime>,
    /// Each day still open to moves -> each player who can move -> where to, and what it does.
    pub moves: BTreeMap<usize, BTreeMap<i64, Vec<Target>>>,
    pub roster: Vec<RosterMove>,
    pub tray: Vec<TrayDay>,
    /// Why nothing staged can be sent, when ESPN takes no changes for the team.
    pub blocked: Option<&'static str>,
    pub rows: Rows,
    pub lanes: Vec<LaneDays>,
    pub adds: Option<MatchupAdds>,
    pub race: Race,
    /// A category league: how the week on screen is projected to end. `grid.projected` there is the categories won
    /// so far plus the values of the games ahead, which is only good for telling two lineups apart.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish: Option<CategoryFinish>,
    /// The matchup view, when it is open.
    pub matchup: Option<MatchupView>,
}

/// What the desk's changes do to the projected week.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, JsonSchema)]
pub struct Gains {
    /// Everything staged.
    pub staged: f64,
    /// Every day at its best, over the lineups as set.
    pub best: f64,
    /// What is previewed.
    pub preview: Option<f64>,
}

/// One place a player can go.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "MoveTarget")]
pub struct Target {
    pub slot: i64,
    /// Who he trades places with; none into a spare spot.
    pub with: Option<i64>,
    pub moves: Vec<(i64, i64)>,
    pub gain: f64,
}

/// What can be done with a roster player as a whole.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RosterMove {
    pub id: i64,
    /// Why he can't be dropped now; none when he can, or is staged to.
    pub drop_refusal: Option<String>,
    /// What dropping him now does.
    pub drop_gain: Option<f64>,
    /// Why his spot can't be streamed.
    pub stream_refusal: Option<String>,
}

/// One column of the tray: what is staged for a day, sent together.
#[derive(Clone, Debug, Default, Serialize, PartialEq, JsonSchema)]
pub struct TrayDay {
    /// None: made now, with today not on the board.
    pub day: Option<usize>,
    pub moves: Vec<TrayMove>,
    pub drops: Vec<Named>,
    pub add: Option<TrayAdd>,
    pub gain: f64,
    /// Why it can't be sent as it stands.
    pub problems: Vec<String>,
}

/// A lineup move in the tray.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct TrayMove {
    pub player: Named,
    pub from: i64,
    pub to: i64,
    pub role: Role,
}

/// An add in the tray, and what it does to the week.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct TrayAdd {
    pub player: Named,
    /// Who leaves for him, and whether that is a staged drop he rides on.
    pub drop: Option<Named>,
    pub rides: bool,
    pub from: Option<usize>,
    /// The day he joins, when that isn't today, and the games of his left from then.
    pub lands: Option<usize>,
    pub games: usize,
    /// When a scheduled one is made, in words.
    pub timing: Option<String>,
    /// The lineup is full on a scheduled one's day, and he can start all the same: `AddPick::bench` says
    /// whether he does.
    pub choice: bool,
    /// The starter with no game who sits if he starts; none when others only shift to make room.
    pub over: Option<Named>,
    /// He joins the bench on his day, and nobody sits for him.
    pub benched: bool,
    pub gain: f64,
    /// Made now, then on each later day he plays.
    pub timings: Vec<Timing>,
    /// Why it can't be made as it stands: one of its day's `problems`.
    pub refusal: Option<String>,
}

/// What an add gains made on one day.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "AddTiming")]
pub struct Timing {
    pub day: Option<usize>,
    pub gain: f64,
}

/// Today's moves: the rows staged, and those one press would stage together.
#[derive(Clone, Debug, Default, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "StagedRows")]
pub struct Rows {
    pub staged: Vec<String>,
    pub together: Vec<String>,
}

/// One lane's week, a cell per day.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct LaneDays {
    pub id: i64,
    pub cells: Vec<Option<LaneCell>>,
}

/// The matchup, day by day and stat by stat.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
#[schemars(rename = "DeskMatchup")]
pub struct MatchupView {
    pub days: Vec<DuelDay>,
    /// The week so far, as ESPN holds it, with the score it stands at and the one it is heading for.
    pub week: WeekSummary,
    pub now: PerSide<f64>,
    pub projected: PerSide<f64>,
    /// A category league: how the week as ESPN holds it is projected to end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish: Option<CategoryFinish>,
    pub bars: Vec<StatBar>,
}

/// The desk for a request. `model`: the sport's model as it stands, for what a category league's games to come are
/// expected to bring, stat by stat; without it the desk has only their values.
pub fn view(req: &DeskRequest, model: Option<&dyn Source>) -> Result<DeskView, Refused> {
    let acted = req.act.iter().flat_map(Act::days);
    check_days(&req.week, req.choices.days().chain(acted).chain(req.look.add.and_then(|a| a.from)))?;
    let mut desk = Desk::new(&req.week, &req.desk, req.choices.clone());
    let model = model.map_or_else(Modeled::default, |m| Modeled {
        worth: DayWorth::of(&desk.source, || req.desk.scoring(desk.source.sport, m), m),
        expected: Expected::of(&desk.source, &req.desk.categories, m),
    });
    model.lay_over_week(&mut desk.source);
    let (desk, changed) = match &req.act {
        Some(act) => {
            let Acted { choices, changed } = apply(&desk, act);
            (desk.with(choices), changed)
        }
        None => (desk, Vec::new()),
    };
    Ok(draw(desk, &req.look, changed, &model))
}

/// What the sport's model says of the games still to play.
#[derive(Default)]
struct Modeled<'a> {
    worth: Option<DayWorth<'a>>,
    expected: Option<Expected<'a>>,
}

impl Modeled<'_> {
    /// Over both rosters' games.
    fn lay_over_week(&self, source: &mut WeekSource) {
        source.mine.iter_mut().chain(&mut source.arriving).for_each(|p| self.lay_over(p.nba_id, &mut p.games));
        source.opponents.iter_mut().for_each(|o| self.lay_over(o.nba_id, &mut o.games));
    }

    /// Over one player's: what each day holds for him, then the line that goes with it.
    fn lay_over(&self, id: Option<i64>, games: &mut [Option<DayGame>]) {
        self.worth.iter().for_each(|w| w.lay_over(id, games));
        self.expected.iter().for_each(|e| e.lay_over(id, games));
    }
}

fn draw(desk: Desk, look: &Look, changed: Vec<usize>, model: &Modeled) -> DeskView {
    let with_lines = |mut p: SourcePlayer| {
        model.lay_over(p.nba_id, &mut p.games);
        p
    };
    let finish = |grid: &WeekGrid| model.expected.as_ref().and_then(|e| e.finish(&desk.source, grid));
    let days = &desk.source.days;
    let base = desk.base();
    let unstaged = desk.unstaged();
    let now = base.projected.you;

    let lanes: Vec<LaneDays> =
        desk.facts.lanes.iter().map(|l| LaneDays { id: l.id, cells: lane_cells(l, days) }).collect();
    let coming = previewed(&desk, look, &lanes).into_iter();
    let coming: Vec<Incoming> = coming.map(|c| Incoming { player: with_lines(c.player), ..c }).collect();
    let preview = (!coming.is_empty()).then(|| desk.grid_with(&coming));
    let gains = Gains {
        staged: round1(now - unstaged.projected.you),
        best: if desk.choices.mode == Mode::Espn { round1(desk.at_best() - now) } else { 0.0 },
        preview: preview.as_ref().map(|g| round1(g.projected.you - now)),
    };
    let moves = moves_left(&desk, &base);
    let roster = roster_moves(&desk, now);
    let tray = tray(&desk, now);
    let staged_add = tray.iter().find_map(|t| t.add.as_ref());
    let grid = preview.unwrap_or(base);
    let previewed: Vec<SourcePlayer> = coming.into_iter().map(|c| c.player).collect();

    let matchup = look.matchup.then(|| {
        let shown = duel_days(&desk.source, &grid, &previewed);
        MatchupView {
            week: week_summary(&desk.source, &duel_days(&desk.source, &unstaged, &[])),
            finish: finish(&unstaged),
            now: unstaged.now,
            projected: unstaged.projected,
            bars: week_bars(&desk.source, &grid, &shown),
            days: shown,
        }
    });
    DeskView {
        changed,
        adds_from: desk.adds_from,
        first_tip: todays_tip(&desk),
        blocked: blocked(&desk),
        rows: rows(&desk),
        adds: adds(&desk, staged_add),
        race: race(&desk.source, &grid, &desk.facts.history, desk.facts.finished),
        stats: look.stats.and_then(|id| desk.free_agent(id)).map(|fa| with_lines(desk.coming(fa, None, None).player)),
        finish: finish(&grid),
        grid,
        previewed,
        gains,
        moves,
        roster,
        tray,
        lanes,
        matchup,
        choices: desk.choices,
        source: desk.source,
    }
}

/// The free agents to preview: the one under the pointer, else the one in the tray, else a lane's plan.
fn previewed(desk: &Desk, look: &Look, lanes: &[LaneDays]) -> Vec<Incoming> {
    if let Some((pick, fa)) = look.add.or(desk.choices.add).and_then(|p| Some((p, desk.free_agent(p.player)?))) {
        return vec![desk.picked(fa, pick)];
    }
    let lane = desk.facts.lanes.iter().zip(lanes).find(|(l, _)| Some(l.id) == look.lane && l.status == "active");
    // The lane replaces its holder, who must be on the roster the grid knows.
    let Some((lane, shown)) = lane.filter(|(l, _)| desk.source.mine.iter().any(|p| p.id == l.holder.player_id)) else {
        return Vec::new();
    };
    let Some(projection) = &lane.projection else { return Vec::new() };
    let (days, sport) = (&desk.source.days, desk.source.sport);
    lane_stretches(lane, &shown.cells, days, |p, from| match desk.free_agent(p.player_id) {
        Some(fa) => fa.on_grid(sport, days, &[], Some(from)),
        None => projected_player(p, projection, sport, days),
    })
}

/// Every move left on every day still open, and what each does to the week.
fn moves_left(desk: &Desk, base: &WeekGrid) -> BTreeMap<usize, BTreeMap<i64, Vec<Target>>> {
    let open = |&day: &usize| base.lineups.editable.get(day).copied().unwrap_or(false);
    let day = |day: usize| {
        let board = desk.board(day)?;
        // From the lineup on screen, to one that is the day's own.
        let (shown, mut held) = (desk.shown(day), desk.held());
        let ir = IrRules { set: desk.ir_set_before(day), from_tomorrow: desk.ir_from_tomorrow(day) };
        held.insert(day);
        // Two players trading places is one lineup, whichever of them is moved.
        let mut gains: HashMap<Staged, f64> = HashMap::new();
        let mut gain = |moves: &[(i64, i64)]| {
            let staged = stage_moves(board, &shown, moves);
            let week = |s: &Staged| round1(desk.week_with_day(day, s, &held) - base.projected.you);
            *gains.entry(staged).or_insert_with_key(week)
        };
        let mut player = |id: i64| -> Vec<Target> {
            let targets = places(board, &shown, &ir, id).into_iter();
            targets.map(|t| Target { gain: gain(&t.moves), ..t }).collect()
        };
        let all = board.players.iter().map(|p| (p.player_id, player(p.player_id)));
        Some((day, all.filter(|(_, t)| !t.is_empty()).collect()))
    };
    (0..desk.boards.len()).filter(open).filter_map(day).collect()
}

/// What of a day's lineup was settled by a move to or from IR.
struct IrRules {
    /// Who is on IR, or off it, whatever the day does (`Desk::ir_set_before`).
    set: HashSet<i64>,
    /// A move made on this day counts from the next (`Desk::ir_from_tomorrow`).
    from_tomorrow: bool,
}

impl IrRules {
    /// Who is staged to IR from tomorrow and has his seat in `slot` tonight.
    fn seated_tonight<'b>(&self, board: &'b LineupState, staged: &Staged, slot: i64) -> Vec<&'b LineupPlayer> {
        let slots = board.sport.slots();
        if !self.from_tomorrow || !slots.is_active(slot) {
            return Vec::new();
        }
        let goes = |p: &&LineupPlayer| p.lineup_slot_id == slot && slot_of(p, staged) == slots.ir();
        board.players.iter().filter(goes).collect()
    }

    /// Whether he may end up in a slot. Nobody goes to IR from tomorrow with another staged into the seat he
    /// has tonight.
    fn lets(&self, board: &LineupState, staged: &Staged, p: &LineupPlayer, slot: i64) -> bool {
        let (ir, seat) = (board.sport.slots().ir(), p.lineup_slot_id);
        if self.set.contains(&p.player_id) && (slot == ir) != (slot_of(p, staged) == ir) {
            return false;
        }
        let others = || occupants(board, staged, seat).iter().filter(|h| h.player_id != p.player_id).count() as i64;
        let leaves_seat = self.from_tomorrow && slot == ir && board.sport.slots().is_active(seat);
        !leaves_seat || others() < slot_capacity(board, seat)
    }
}

/// Where a player may go: into a slot with a spare spot, or in place of each holder of a full one who
/// can take his. Each with the moves it makes, its gain still to be worked out.
fn places(board: &LineupState, staged: &Staged, ir: &IrRules, id: i64) -> Vec<Target> {
    let Some(mover) = board.players.iter().find(|p| p.player_id == id) else { return Vec::new() };
    let own = slot_of(mover, staged);
    let slots = board.sport.slots();
    let mut out = Vec::new();
    if !slots.touches(own) {
        return out;
    }
    let can = |p: &LineupPlayer, slot: i64| {
        !locked_out(board, p, slot) && can_occupy(board, p, slot) && ir.lets(board, staged, p, slot)
    };
    for &slot in slots.order().iter().filter(|&&s| s != own && can(mover, s)) {
        let capacity = slot_capacity(board, slot);
        let holders = occupants(board, staged, slot);
        let tonight = ir.seated_tonight(board, staged, slot).iter().filter(|p| p.player_id != id).count();
        if capacity > (holders.len() + tonight) as i64 {
            out.push(Target { slot, with: None, moves: vec![(id, slot)], gain: 0.0 });
        } else if capacity > 0 {
            let trades = holders.iter().filter(|h| can(h, own)).map(|h| h.player_id);
            let trade = |with| Target { slot, with: Some(with), moves: vec![(id, slot), (with, own)], gain: 0.0 };
            out.extend(trades.map(trade));
        }
    }
    out
}

/// For each roster player, what dropping him now does or why he can't be, and why his spot can't be
/// streamed.
fn roster_moves(desk: &Desk, now: f64) -> Vec<RosterMove> {
    let gain = |id: i64| {
        let from = desk.drops_from?;
        let leaves: Vec<Leave> = desk.leaves.iter().copied().chain([desk.leave(id, from)]).collect();
        let staged = unstage_from(&desk.boards, &desk.choices.staged, id, from);
        Some(round1(desk.week_with(&leaves, &staged, &[]) - now))
    };
    let player = |p: &SourcePlayer| {
        let dropped = desk.choices.drops.contains(&p.id);
        let drop_refusal = if dropped { None } else { desk.drop_refusal(p.id) };
        let drop_gain = if dropped || drop_refusal.is_some() { None } else { gain(p.id) };
        RosterMove { id: p.id, drop_refusal, drop_gain, stream_refusal: stream_refusal(desk, p.id) }
    };
    week_roster(&desk.source).into_iter().map(player).collect()
}

/// Why a player's spot can't be streamed; none when it can.
fn stream_refusal(desk: &Desk, id: i64) -> Option<String> {
    let say = |why: &str| Some(why.to_string());
    if !desk.facts.sample && desk.espn_today().is_none() {
        return say("Stream lanes need an ESPN team.");
    }
    if desk.choices.drops.contains(&id) {
        return say("He's staged to drop.");
    }
    if desk.facts.protected.contains(&id) {
        return say("He's protected, and a lane would drop him: unprotect him to stream his spot.");
    }
    let on_ir = |b: &LineupState| {
        let ir = b.sport.slots().ir();
        b.players.iter().any(|p| p.player_id == id && p.lineup_slot_id == ir)
    };
    room_refusal(&desk.facts.lanes, id).or_else(|| {
        anchor(desk.raw, desk.today).filter(|b| on_ir(b)).and_then(|_| say("A player on IR holds no spot to stream."))
    })
}

/// Why ESPN refuses a day whose moves to IR count from tomorrow: somebody else is staged into the seat one of
/// them has until then.
fn seats_kept(desk: &Desk, day: usize, board: &LineupState) -> Vec<String> {
    let (staged, slots) = (desk.staging(day), board.sport.slots());
    let ir = IrRules { set: HashSet::new(), from_tomorrow: desk.ir_from_tomorrow(day) };
    let mut out = Vec::new();
    for &slot in slots.order() {
        let seated = ir.seated_tonight(board, staged, slot);
        if (seated.len() + occupants(board, staged, slot).len()) as i64 > slot_capacity(board, slot) {
            let why =
                |name| format!("{name} goes to IR from tomorrow and has the {} spot until then", slots.name(slot));
            out.extend(seated.first().map(|p| why(&p.name)));
        }
    }
    out
}

/// Everything staged, by the day it is sent on: the lineup moves, the drops made now, the add.
fn tray(desk: &Desk, now: f64) -> Vec<TrayDay> {
    let mut columns: BTreeMap<Option<usize>, TrayDay> = BTreeMap::new();
    // Whose IR move can't be sent yet, and the day it is staged on.
    let mut waiting: HashMap<i64, &str> = HashMap::new();
    for day in 0..desk.boards.len() {
        let Some(board) = desk.board(day) else { continue };
        let staged = desk.day_moves(day);
        if staged.is_empty() {
            continue;
        }
        let moves = staged.iter().map(|m| TrayMove {
            player: board
                .players
                .iter()
                .find(|p| p.player_id == m.player_id)
                .map_or_else(|| desk.named(m.player_id), |p| Named { id: p.player_id, name: p.name.clone() }),
            from: m.from_slot_id,
            to: m.to_slot_id,
            role: m.role(board.sport),
        });
        let mut problems: Vec<String> = validate(board, desk.staging(day)).into_iter().map(|e| e.message).collect();
        problems.extend(seats_kept(desk, day, board));
        let of_ir = |m: &&lineup_rules::Move| m.is_of_ir(board.sport);
        let on_espn = lineup_rules::moves(board, desk.staging(day));
        let needs = on_espn.iter().filter(of_ir).find_map(|m| waiting.get(&m.player_id));
        problems.extend(desk.ir_waits(day, &staged).or_else(|| {
            let why = |dow| format!("This lineup has {dow}'s IR move in it, which can't be sent yet");
            needs.map(why)
        }));
        if !problems.is_empty() {
            waiting.extend(staged.iter().filter(of_ir).map(|m| (m.player_id, desk.source.days[day].dow.as_str())));
        }
        let others: HashSet<usize> = desk.held().into_iter().filter(|&d| d != day).collect();
        let column = TrayDay {
            day: Some(day),
            moves: moves.collect(),
            gain: now - desk.week_with_day(day, &Staged::new(), &others),
            problems,
            ..TrayDay::default()
        };
        columns.insert(Some(day), column);
    }

    // The drops that go to ESPN on their own: the one an add rides on goes with the add.
    let alone: Vec<i64> = desk.choices.drops.iter().copied().filter(|&id| Some(id) != desk.paired).collect();
    if !alone.is_empty() {
        let column = columns.entry(desk.today).or_insert_with(|| TrayDay { day: desk.today, ..TrayDay::default() });
        let kept: Vec<Leave> = desk.leaves.iter().copied().filter(|l| !alone.contains(&l.id)).collect();
        column.gain += now - desk.week_with(&kept, &desk.choices.staged, &[]);
        column.problems.extend(alone.iter().filter_map(|&id| desk.drop_refusal(id)));
        column.drops = alone.into_iter().map(|id| desk.named(id)).collect();
    }

    if let Some(add) = staged_add(desk) {
        // Made now it sits in today's column.
        let day = add.from.or(desk.today);
        let column = columns.entry(day).or_insert_with(|| TrayDay { day, ..TrayDay::default() });
        column.gain += add.gain;
        column.problems.extend(add.refusal.clone());
        column.add = Some(add);
    }
    columns.into_values().map(|c| TrayDay { gain: round1(c.gain), ..c }).collect()
}

/// The add in the tray.
fn staged_add(desk: &Desk) -> Option<TrayAdd> {
    let pick = desk.choices.add?;
    let fa = desk.free_agent(pick.player)?;
    let roster = week_roster(&desk.source);
    let leaves = pick.drop.or(desk.paired);
    let leaving = leaves.and_then(|id| roster.iter().find(|p| p.id == id));
    if pick.drop.is_some() && leaving.is_none() {
        return None;
    }
    let player = Named { id: fa.player_id, name: fa.name.clone() };
    let drop = leaves.map(|id| desk.named(id));
    let refusal = add_refusal(
        &Add {
            player: &player,
            on_waivers: fa.acquisition_status.as_deref() == Some("waivers"),
            drop: drop.as_ref(),
            board: desk.espn_today(),
            scheduled: pick.from.is_some(),
            after_tip: desk.adds_from.is_some(),
            tomorrow: desk.tomorrow(),
            sample: desk.facts.sample,
        },
        &desk.holds(),
    );

    let days = &desk.source.days;
    let lands = pick.from.or(desk.adds_from);
    let timing = pick.from.map(|day| pickup_timing(days, &desk.boards, day, desk.source.today_index, desk.adds_from));
    let gain = |from: Option<usize>| add_gain(desk, fa, AddPick { from, ..pick });
    let seat = desk.seated(fa, pick);
    let mut later: Vec<usize> =
        fa.game_days.iter().copied().filter(|&d| schedulable(desk, d)).chain(pick.from).collect();
    later.sort_unstable();
    later.dedup();
    let timings = std::iter::once(None).chain(later.into_iter().map(Some));
    Some(TrayAdd {
        player,
        drop,
        rides: pick.drop.is_none() && desk.paired.is_some(),
        from: pick.from,
        lands,
        games: fa.game_days.iter().filter(|&&d| lands.is_none_or(|l| d >= l)).count(),
        timing,
        choice: seat.choice,
        over: seat.over.map(|id| desk.named(id)),
        benched: seat.benched,
        gain: gain(pick.from),
        timings: timings.map(|day| Timing { day, gain: gain(day) }).collect(),
        refusal,
    })
}

/// A day a pickup can be scheduled for: one ahead that ESPN numbers, and not the one an add made now
/// lands on already.
pub fn schedulable(desk: &Desk, day: usize) -> bool {
    let numbered = desk.raw.iter().flatten().any(|b| b.scoring_period_id.is_some());
    let ahead = desk.source.days.get(day).is_some_and(|d| d.kind == DayKind::Future);
    ahead && numbered && Some(day) != desk.adds_from
}

/// What an add does to the week, made on a day (none: now). One riding on a staged drop counts that drop
/// with it, leaving when he joins.
fn add_gain(desk: &Desk, fa: &FreeAgent, pick: AddPick) -> f64 {
    let coming = [desk.picked(fa, pick)];
    let (Some(paired), Some(today)) = (desk.paired, desk.today) else {
        return round1(desk.finish_with(&coming).week - desk.finish_with(&[]).week);
    };
    let staged = &desk.choices.staged;
    let without: Vec<Leave> = desk.leaves.iter().copied().filter(|l| l.id != paired).collect();
    let gone = desk.leave(paired, pick.from.or(desk.adds_from).unwrap_or(today));
    let with: Vec<Leave> = without.iter().copied().chain([gone]).collect();
    round1(desk.week_with(&with, staged, &coming) - desk.week_with(&without, staged, &[]))
}

fn blocked(desk: &Desk) -> Option<&'static str> {
    let sends = (0..desk.boards.len()).filter(|&d| !desk.day_moves(d).is_empty());
    let shut = sends.filter_map(|d| desk.board(d)).find(|b| !b.can_write && !desk.facts.sample)?;
    Some(write_blocked(shut.write_blocked_reason.as_deref()))
}

fn rows(desk: &Desk) -> Rows {
    let Some((day, board)) = desk.today_board() else { return Rows::default() };
    let staged = desk.staging(day);
    let kept = desk.choices.add.map(|a| AddPick { took: None, ..a });
    let moves = &desk.facts.moves;
    let on = moves.iter().filter(|r| r.is_staged(board, staged) || (kept.is_some() && r.add() == kept));
    Rows {
        staged: on.map(|r| r.id.clone()).collect(),
        together: stage_all(board, staged, moves).1.into_iter().map(|r| r.id.clone()).collect(),
    }
}

/// The matchup's adds, the pickups waiting and the tray's add counted beside ESPN's own count.
pub(crate) fn adds(desk: &Desk, staged: Option<&TrayAdd>) -> Option<MatchupAdds> {
    let limits = desk.facts.adds.as_ref()?;
    let pending: Vec<NaiveDate> = desk.facts.pickups.iter().map(|p| p.date).collect();
    let lands = |a: &TrayAdd| -> Option<NaiveDate> {
        match a.lands {
            Some(day) => desk.source.days.get(day)?.date.parse().ok(),
            None => desk.espn_today()?.nba_date.as_deref()?.parse().ok(),
        }
    };
    let staged: Vec<Option<NaiveDate>> = staged.map(lands).into_iter().collect();
    Some(matchup_adds(limits, &pending, &staged))
}

fn todays_tip(desk: &Desk) -> Option<NaiveDateTime> {
    let day = desk.source.days.get(desk.source.today_index?)?.date.parse().ok()?;
    first_tip(anchor(desk.raw, desk.today)?, day)
}
