//! Autoslot across the days left in the matchup week, and the lineup ESPN will hold for each day when
//! a send gets to it. A port of the frontend's `lib/week-autoslot.ts`.
//!
//! ESPN keeps one lineup per day, and an edit carries into the days after it until one has its own
//! edit. A send writes days earliest first, so a later day is written onto whatever an earlier day's
//! write carried into it: when Monday's write starts a player who has no game on Tuesday, Tuesday has
//! him started too until Tuesday's own write moves him back.
//!
//! A day autoslot fills is "held": its lineup is the plan, whatever an earlier day carries in. Its
//! staging is kept as a slot for every player (not only the ones that differ from the board), so its
//! moves are worked out against the lineup the send finds that day, and a held day whose plan is the
//! lineup ESPN already has is still written when an earlier day's edit would carry over it. Days
//! nobody held keep carrying, as on ESPN.
//!
//! A move to or from IR reaches every later day, held or with an edit of its own (`IrMoves`).
//!
//! Whether an edit will reach a day is read the way the week's grid reads it: a day whose lineup is the
//! day before's (players leaving aside) has no edit of its own yet.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::lineup_rules::{moves, unstage, Move};
use crate::week::board::{normalize, slot_of, IrMoves, LineupPlayer, LineupState, Staged};
use crate::week::grid::{week_roster, Leave};
use crate::week::plan::{active_slots, PlanCandidate, PlanSlot};
use crate::week::source::{is_out_status, DayGame, WeekSource};
use crate::week::worth::{candidates, counted, plan_either, saved, Stands, Turn};

/// Where everyone sits on a day: a slot for each player.
pub type Lineup = BTreeMap<i64, i64>;

/// The week's staging as a send will find it.
#[derive(Clone, Copy)]
pub struct Carry<'a> {
    /// Each day's board, with the players staged to drop already gone from it.
    pub boards: &'a [Option<LineupState>],
    pub staged: &'a BTreeMap<usize, Staged>,
    /// The days whose staging is their whole lineup.
    pub held: &'a BTreeSet<usize>,
    pub today: Option<usize>,
    /// The first day still to play. Nothing is sent to an earlier one, and nothing carries out of it.
    pub first_open: usize,
    /// The players staged to drop, each gone from a day on.
    pub leaves: &'a [Leave],
}

/// The whole lineup a staging makes.
pub fn whole_lineup(board: &LineupState, staged: &Staged) -> Lineup {
    board.players.iter().map(|p| (p.player_id, slot_of(p, staged))).collect()
}

/// The board with everyone where a lineup puts them. A player it doesn't name stays put.
pub fn with_lineup(board: &LineupState, lineup: Option<&Lineup>) -> LineupState {
    let mut out = board.clone();
    if let Some(lineup) = lineup {
        for p in &mut out.players {
            p.lineup_slot_id = slot_of(p, lineup);
        }
    }
    out
}

/// Each day's lineup on ESPN just before the send writes it, once every staged day before it has gone:
/// what an earlier day's write carries in, or its own when it has an edit of its own. None for a day
/// already played or not read.
pub fn lineups_before_send(carry: &Carry) -> Vec<Option<Lineup>> {
    lineups_sent(carry).into_iter().map(|day| day.map(|(before, _)| before)).collect()
}

/// Each day's lineup just before the send writes it, and as the send leaves it.
pub fn lineups_sent(carry: &Carry) -> Vec<Option<(Lineup, Lineup)>> {
    let less_gone = |lineup: &Lineup, day: usize| -> Lineup {
        let gone = |id: &i64| carry.leaves.iter().any(|x| day >= x.from && x.id == *id);
        lineup.iter().filter(|(id, _)| !gone(id)).map(|(id, slot)| (*id, *slot)).collect()
    };
    let none = Staged::new();
    let on = |lineup: &Lineup, id: i64| lineup.get(&id).copied();
    // The last day read: its own lineup on ESPN, and what the send leaves it as.
    let mut last: Option<(Lineup, Lineup)> = None;
    let mut of_ir = IrMoves::default();
    let mut out = Vec::with_capacity(carry.boards.len());
    for (day, board) in carry.boards.iter().enumerate() {
        let Some(board) = board.as_ref().filter(|_| day >= carry.first_open) else {
            out.push(None);
            continue;
        };
        let raw = whole_lineup(board, &none);
        let carried = last.as_ref().filter(|(own, _)| raw == less_gone(own, day)).map(|(_, sent)| less_gone(sent, day));
        let with_ir = |mut lineup: Lineup| {
            let moved = of_ir.lay(board, |id| on(&lineup, id), |id| on(carried.as_ref()?, id));
            lineup.extend(moved);
            lineup
        };
        let before = with_ir(carried.clone().unwrap_or_else(|| raw.clone()));
        let staged = normalize(board, carry.staged.get(&day).unwrap_or(&none));
        // A held day ends as planned. Any other staged day's send moves only the players it names,
        // from wherever the lineup carried in has them.
        let sent: Lineup = if carry.held.contains(&day) {
            with_ir(whole_lineup(board, &staged))
        } else {
            before.iter().map(|(id, slot)| (*id, staged.get(id).copied().unwrap_or(*slot))).collect()
        };
        of_ir.add(board, Some(day) != carry.today, |id| on(&raw, id), |id| on(&sent, id));
        last = Some((raw, sent.clone()));
        out.push(Some((before, sent)));
    }
    out
}

/// A held day's moves as the send will make them: from the lineup carried in to the plan.
pub fn held_moves(board: &LineupState, before: Option<&Lineup>, staged: &Staged) -> Vec<Move> {
    moves(&with_lineup(board, before), &whole_lineup(board, staged))
}

/// One of a held day's moves taken back: he, and whoever he swaps with, stays where the lineup carried
/// in has him. The day's whole lineup again.
pub fn unstage_held(board: &LineupState, before: Option<&Lineup>, staged: &Staged, id: i64) -> Staged {
    let from = with_lineup(board, before);
    let on_from = normalize(&from, &whole_lineup(board, staged));
    whole_lineup(&from, &unstage(&from, &on_from, id))
}

/// The week's staging once autoslot has planned some of its days.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Planned {
    pub staged: BTreeMap<usize, Staged>,
    pub held: BTreeSet<usize>,
    /// The planned days whose staged moves changed.
    pub changed: Vec<usize>,
}

/// Plans `days` with `plan`, each on the lineup it will have once the days before it are sent, and holds
/// them. `plan` gets that lineup as a board and answers with the day's staging on it, or none to leave
/// the day as it is.
pub fn plan_days(
    carry: &Carry,
    days: &[usize],
    mut plan: impl FnMut(usize, &LineupState) -> Option<Staged>,
) -> Planned {
    let mut out = Planned { staged: carry.staged.clone(), held: carry.held.clone(), changed: Vec::new() };
    let days: BTreeSet<usize> = days.iter().copied().filter(|&d| d >= carry.first_open).collect();
    for day in days {
        let Some(board) = carry.boards.get(day).and_then(Option::as_ref) else { continue };
        let before = lineups_before_send(&Carry { staged: &out.staged, held: &out.held, ..*carry });
        let from = with_lineup(board, before[day].as_ref());
        let Some(staged) = plan(day, &from) else { continue };
        let whole = whole_lineup(&from, &staged);
        let had_moves = out.staged.get(&day).is_some_and(|s| !normalize(board, s).is_empty());
        let sends = !moves(&from, &whole).is_empty();
        if !sends && normalize(board, &whole).is_empty() {
            // The plan is the lineup ESPN has for the day and nothing carries over it: nothing to stage.
            out.held.remove(&day);
            out.staged.remove(&day);
        } else {
            out.staged.insert(day, whole);
            out.held.insert(day);
        }
        if had_moves || sends {
            out.changed.push(day);
        }
    }
    out
}

/// Starts bench players in the active spots a staging leaves open on a day, ones without a game too: it
/// changes no score, and a lineup with no open spot reads better than one with six on the bench (James,
/// 2026-11-23).
///
/// Only `idle` players go in (no game that day, or out), so nobody who would score is moved. Everyone
/// already in an active spot stays in one, shifting only when that opens a spot someone can take (a
/// free spot he fits is used first), and one who plays only to a spot for the kind of player he is in now;
/// the healthy go in before the out, then the higher average. Locked players and IR never move.
pub fn fill_open_spots(board: &LineupState, staged: &Staged, idle: impl Fn(&LineupPlayer) -> bool) -> Staged {
    let slots = board.sport.slots();
    let mut room: Vec<(i64, i64)> = Vec::new();
    for s in board.slots.iter().filter(|s| slots.is_active(s.slot_id) && s.count > 0) {
        room.push((s.slot_id, s.count));
    }
    let mut starters: Vec<(i64, i64)> = Vec::new();
    let mut fillers: Vec<&LineupPlayer> = Vec::new();
    let mut fits: HashMap<i64, Vec<i64>> = HashMap::new();
    for p in &board.players {
        let at = slot_of(p, staged);
        let seat = room.iter().position(|(slot, _)| *slot == at);
        if let Some(i) = seat.filter(|_| p.locked || !p.eligible_slot_ids.contains(&at)) {
            // He keeps his spot whatever happens: it isn't free.
            room[i].1 -= 1;
            continue;
        }
        if p.locked {
            continue;
        }
        let free_to = |slot: i64| seat.is_none() || slots.player_kind(slot) == slots.player_kind(at) || idle(p);
        let open = |x: &i64| room.iter().any(|(slot, _)| slot == x) && free_to(*x);
        let takes: Vec<i64> = p.eligible_slot_ids.iter().copied().filter(open).collect();
        if seat.is_some() {
            starters.push((p.player_id, at));
        } else if at == slots.bench() && !takes.is_empty() && idle(p) {
            fillers.push(p);
        }
        fits.insert(p.player_id, takes);
    }
    // One entry per spot with its holder (none: open), the starters where they sit.
    let mut spots: Vec<Spot> =
        room.iter().flat_map(|&(slot, n)| (0..n).map(move |_| Spot { slot, holder: None })).collect();
    for (id, at) in starters {
        let Some(spot) = spots.iter_mut().find(|s| s.slot == at && s.holder.is_none()) else {
            return staged.clone(); // More starters than spots: leave the day as it is.
        };
        spot.holder = Some(id);
    }
    let full = |spots: &[Spot]| spots.iter().all(|s| s.holder.is_some());
    if full(&spots) || fillers.is_empty() {
        return staged.clone();
    }
    let healthy = |p: &LineupPlayer| !is_out_status(p.injury_status.as_deref());
    fillers.sort_by(|a, b| {
        let by_avg = b.avg_points.partial_cmp(&a.avg_points).unwrap_or(Ordering::Equal);
        healthy(b).cmp(&healthy(a)).then(by_avg).then(a.player_id.cmp(&b.player_id))
    });
    for p in fillers {
        if full(&spots) {
            break;
        }
        seat_in(p.player_id, &mut HashSet::new(), &fits, &mut spots);
    }
    let mut out = staged.clone();
    out.extend(spots.iter().filter_map(|s| s.holder.map(|id| (id, s.slot))));
    normalize(board, &out)
}

struct Spot {
    slot: i64,
    holder: Option<i64>,
}

/// An augmenting path: the player takes a spot he fits, its holder shifting along to another.
fn seat_in(id: i64, seen: &mut HashSet<usize>, fits: &HashMap<i64, Vec<i64>>, spots: &mut [Spot]) -> bool {
    let options: Vec<usize> =
        (0..spots.len()).filter(|i| !seen.contains(i) && fits[&id].contains(&spots[*i].slot)).collect();
    if let Some(&open) = options.iter().find(|&&i| spots[i].holder.is_none()) {
        spots[open].holder = Some(id);
        return true;
    }
    for i in options {
        if !seen.insert(i) {
            continue;
        }
        let Some(holder) = spots[i].holder else { continue };
        if seat_in(holder, seen, fits, spots) {
            spots[i].holder = Some(id);
            return true;
        }
    }
    false
}

/// A bench player who can't score today: no game, or out.
pub fn idle_today(p: &LineupPlayer) -> bool {
    !p.has_game_today || is_out_status(p.injury_status.as_deref())
}

/// Whether he can play a game: one who is out now plays a later one only when that game's own ruling says he can.
fn can_play(p: &LineupPlayer, game: &DayGame) -> bool {
    !game.out && (game.ruling.is_some() || !is_out_status(p.injury_status.as_deref()))
}

/// The starts of the days left that are better left to others, under the league's limit: whose and when. `set`: the days
/// whose lineup is settled, as it will be. Their starts are made whatever comes, and there are no others on them. On
/// the other days whoever isn't on IR by then may start: `carried` is the lineup the days before bring into one.
pub fn starts_kept<'a>(
    boards: &[Option<LineupState>],
    source: &WeekSource,
    first_open: usize,
    carried: impl Fn(usize) -> Option<&'a Lineup>,
    set: &HashMap<usize, Staged>,
) -> HashSet<(i64, usize)> {
    let limited = source.limit.as_ref().zip(source.used_on());
    let Some(((limit, used_on), slots)) = limited.zip(boards.iter().flatten().next().map(starting_slots)) else {
        return HashSet::new();
    };
    let everyone = week_roster(source);
    let table = source.sport.slots();
    let mut turns = Vec::new();
    for (day, board) in boards.iter().enumerate().skip(first_open) {
        let (Some(board), Some(on)) = (board, source.days.get(day).and_then(|d| d.on())) else { continue };
        let lined_up = set.get(&day);
        for p in &board.players {
            let into = || carried(day).and_then(|lineup| lineup.get(&p.player_id).copied()).unwrap_or(p.lineup_slot_id);
            let slot = lined_up.map_or_else(into, |staged| slot_of(p, staged));
            let seat = lined_up.and_then(|_| table.is_active(slot).then(|| table.player_kind(slot)));
            if slot == table.ir() || (lined_up.is_some() && seat.is_none()) {
                continue;
            }
            let game = everyone.iter().find(|m| m.id == p.player_id).and_then(|m| m.games.get(day)?.as_ref());
            let game = game.filter(|game| can_play(p, game));
            turns.extend(
                game.and_then(|game| Turn::of(p.player_id, day, on, game, seat, &p.eligible_slot_ids, board.sport)),
            );
        }
    }
    saved(&counted(&turns, &slots, &limit.you, used_on))
}

fn starting_slots(board: &LineupState) -> Vec<PlanSlot> {
    active_slots(Some(board), board.sport, 0)
}

/// The best lineup for a later day, as staging on that day's ESPN lineup: everyone healthy with a game
/// seated to make the most projected points, at that night's price where the day's board has one. A player
/// out now plays a later game only when that game's own ruling says he can. One whose price that night is
/// below 0 sits, even if his spot stays open, and so does one whose start is `kept` for a better one
/// (`starts_kept`).
/// Players who don't play keep a spot that's still free, and the spots still open go to bench players
/// who don't play either (`fill_open_spots`). IR is untouched.
pub fn best_day_staging(board: &LineupState, source: &WeekSource, day: usize, kept: &HashSet<(i64, usize)>) -> Staged {
    let everyone = week_roster(source);
    let of = |id: i64| everyone.iter().copied().find(|p| p.id == id);
    let table = board.sport.slots();
    let on_ir = |p: &LineupPlayer| p.lineup_slot_id == table.ir();
    let plays = |p: &LineupPlayer| {
        let game = of(p.player_id).and_then(|m| m.games.get(day)).and_then(Option::as_ref);
        !on_ir(p) && game.is_some_and(|g| !g.rests && can_play(p, g))
    };
    let slots = starting_slots(board);
    let playing: Vec<(i64, Vec<PlanCandidate>)> = board
        .players
        .iter()
        .filter(|p| plays(p))
        .map(|p| {
            let eligible = p.eligible_slot_ids.iter().copied().filter(|&s| table.is_active(s)).collect();
            let stands =
                Stands { starts: table.is_active(p.lineup_slot_id), saved: kept.contains(&(p.player_id, day)) };
            let his = of(p.player_id).map(|m| candidates(m, day, eligible, stands, board.sport));
            (p.player_id, his.unwrap_or_default())
        })
        .collect();
    // Who would cost points, or whose start is kept: where he sits he would make it.
    let waits = |id: &i64| kept.contains(&(*id, day));
    let sits: HashSet<i64> = playing.iter().filter(|(id, c)| c.is_empty() || waits(id)).map(|(id, _)| *id).collect();
    let costs = |p: &LineupPlayer| sits.contains(&p.player_id);
    let (playing, as_what): (Vec<i64>, Vec<Vec<PlanCandidate>>) =
        playing.into_iter().filter(|(_, c)| !c.is_empty()).unzip();
    let plan = plan_either(&as_what, &slots, board.sport);
    let mut used: HashMap<i64, i64> = HashMap::new();
    for &slot in plan.values() {
        *used.entry(slot).or_insert(0) += 1;
    }
    let count = |slot: i64| board.slots.iter().find(|x| x.slot_id == slot).map_or(0, |x| x.count);
    let mut target: Staged = plan.iter().map(|(&id, &slot)| (id, slot)).collect();
    // Players who don't play stay where they sit while it's free.
    for p in board.players.iter().filter(|p| !plan.contains_key(&p.player_id) && !on_ir(p)) {
        let at = p.lineup_slot_id;
        let keeps = table.is_active(at) && !costs(p) && count(at) > used.get(&at).copied().unwrap_or(0);
        let slot = if keeps { at } else { table.bench() };
        target.insert(p.player_id, slot);
        *used.entry(slot).or_insert(0) += 1;
    }
    let playing: HashSet<i64> = playing.into_iter().collect();
    fill_open_spots(board, &normalize(board, &target), |p| !playing.contains(&p.player_id) && !costs(p))
}
