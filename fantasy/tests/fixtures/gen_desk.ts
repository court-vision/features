// The desk parity fixture (desk_parity.json.gz): random weeks (gen_week.ts) with random choices on
// them, worked out as the Week desk's component worked them out in the browser (WeekTerminal.tsx and
// Market.tsx, their memos written out here as plain functions). One rule is newer than the browser's
// (James, 2026-12-22): a later day is planned from the lineup carried into it, and sent from it
// (`hold`, `shown`, `setDay`). Slips of the browser's are put right here as they are in Rust:
// - the matchup view prices a player by the night, as the grid does (`matchupDay`), and whoever counts
//   alone in a spot leads it, below zero too (`edgeOf`);
// - a finished points race ends on the official score (`ended`);
// - a free agent's games before a scheduled swap are too soon to count (`row` in `poolOf`), and one a lane
//   brings back later keeps his games from his first run on (`firstRun`);
// - an add made after the day's first tip joins tomorrow's roster, not today's (`tomorrow`, `gone`);
// - a player out now is planned for a later game whose own ruling says he can play (`ruled`);
// - taking a move of today's back keeps the others staged while there is room (`unstageRow`);
// - a free agent nobody knows changes nothing, and a send lets go only of the drops it names (`pressed`).
// Run from a frontend checkout of fc37023 (December 22, 2026), the last that works the week out in the
// browser:
//   FRONTEND=$PWD bun ../features/fantasy/tests/fixtures/gen_week.ts 12 23 /tmp/week.json
//   FRONTEND=$PWD bun ../features/fantasy/tests/fixtures/gen_desk.ts /tmp/week.json 23 /tmp/desk.json
//   gzip -9n < /tmp/desk.json > ../features/fantasy/tests/fixtures/desk_parity.json.gz
const FE = process.env.FRONTEND ?? process.cwd();
const lib = (name: string) => import(`${FE}/src/lib/${name}`);
const { sourceFromApi, sourceFromStreamer } = await lib("week-source");
const { pastSourceFromApi } = await lib("past-week");
const { withVerdicts } = await lib("availability");
const { avgOn, buildWeekGrid, weekRoster, defaultViewDay } = await lib("week-grid");
const L = await lib("lineup-editor");
const { withoutDropped, unstageEverywhere, dropBlockedReason, addDropBlockedReason } = await lib("drops");
const A = await lib("week-autoslot");
const M = await lib("market");
const { faValue } = await lib("live-prices");
const LN = await lib("lanes");
const { pickupTiming } = await lib("pickups");
const { matchupAdds, addsRoom } = await lib("matchup-adds");
const T = await lib("daily-actions");
const { buildMatchupDay, dayBars, weekBars } = await lib("matchup-day");
const { weekSummary } = await lib("matchup-week");
const R = await lib("matchup-race");
const { etInstant } = await lib("local-time");
const { writeBlockedCopy } = await import(`${FE}/src/types/lineup-editor`);

const [, , weeksArg, seedArg, outArg] = process.argv;
let seed = Number(seedArg ?? 1);
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const chance = (p: number) => rand() < p;
const int = (a: number, b: number) => a + Math.floor(rand() * (b - a + 1));
const pick = <X,>(xs: readonly X[]): X => xs[Math.floor(rand() * xs.length)];
const some = <X,>(xs: readonly X[], p: number) => xs.filter(() => chance(p));
const r1 = (n: number) => Math.round(n * 10) / 10;
const NO_DROP = -1;
/** Free agents' ids, clear of the rosters gen_week.ts makes. */
const FA = 900_000;
const IR = 13, BE = 12;

type Choices = { staged: Record<number, Record<number, number>>; held: number[]; drops: number[]; add: any; mode: string; view_day: number | null };

const dayDate = (facts: any, i: number) => facts.week.days.find((d: any) => d.day_index === i)?.date;

function scenario(facts: any, ask: any) {
  const n = facts.week.days.length;
  const kinds = Array.from({ length: n }, (_, i) => facts.week.days.find((d: any) => d.day_index === i).day_type);
  const finished = kinds.every((k) => k === "past") && chance(0.8);
  if (finished) {
    // A week opened after it ended is its stored lineups and its final, nothing else.
    const cats = facts.live?.scoring_format === "categories" || facts.matchup?.scoring_format === "categories";
    const cmp = (facts.live ?? facts.matchup)?.category_comparison ?? null;
    Object.assign(facts, { live: null, matchup: null, boards: null, today_day: null, verdicts: [] });
    facts.week.final = { your_team_name: "Paint Beasts", opponent_team_name: "Rim Runners", your_score: r1(rand() * 900), opponent_score: r1(rand() * 900),
      result: "win", scoring_format: cats ? "categories" : "points", category_comparison: chance(0.9) ? cmp : null };
  }
  const open = kinds.flatMap((k, i) => (k === "past" ? [] : [i]));
  // ESPN's own weeks: a later day has the lineup of the day before until it is edited, so an edit carries.
  if (chance(0.7)) {
    let last: any = null;
    for (const b of facts.boards ?? []) {
      if (!b) continue;
      const edited = chance(0.2);
      if (last && !edited) for (const p of b.players) p.lineup_slot_id = last.get(p.player_id) ?? p.lineup_slot_id;
      last = new Map(b.players.map((p: any) => [p.player_id, p.lineup_slot_id]));
    }
  }
  const closed = chance(0.08);
  for (const b of facts.boards ?? []) {
    if (!b) continue;
    b.can_write = !closed;
    b.write_blocked_reason = closed ? "not_team_owner" : null;
    b.first_game_time_et = pick(["19:00", "15:30", null]);
    for (const p of b.players) p.game_started = p.locked && chance(0.7);
  }
  const mine = [...new Set((facts.week.days as any[]).flatMap((d) => d.your_team.roster.map((p: any) => p.player_id)))] as number[];
  const board = (facts.today_day != null ? facts.boards?.[facts.today_day] : null) ?? facts.boards?.find((b: any) => !!b);
  const roster: number[] = board ? board.players.map((p: any) => p.player_id) : mine;
  const free = Array.from({ length: int(5, 9) }, (_, i) => {
    const game_days = open.filter(() => chance(0.5));
    return {
      player_id: FA + i, nba_player_id: 2 * FA + i, name: `Free Agent${i}`, team: pick(["OKC", "BOS", "UTA"]), valid_positions: pick([["PG"], ["SG", "SF"], ["PF", "C"], ["C"], ["SF"]]),
      injury_status: pick([null, null, "OUT", "DAY_TO_DAY"]), acquisition_status: pick(["free_agent", "free_agent", "waivers"]), avg_points_last_n: chance(0.8) ? r1(rand() * 45) : null, avg_points_season: r1(rand() * 40),
      game_days, live_values: chance(0.6) ? game_days.map(() => r1(rand() * 45)) : null, games_remaining: game_days.length,
    };
  });
  const lp = (id: number) => ({ player_id: id, name: id >= FA ? `Free Agent${id - FA}` : `Player ${id}`, team: "OKC", nba_player_id: null });
  const lanes = Array.from({ length: pick([0, 0, 1, 1, 2, 4]) }, (_, i) => {
    const holder = lp(pick(roster));
    const days = open.filter(() => chance(0.85)).map((d) => ({ nba_date: dayDate(facts, d), scoring_period_id: 40 + d, player: chance(0.3) ? holder : lp(FA + int(0, 10)), value: chance(0.8) ? r1(rand() * 30) : 0, switch: chance(0.5) }));
    const events = Array.from({ length: int(0, 3) }, (_, j) => ({ id: j, action: pick(["switch", "keep", "blocked"]), nba_date: dayDate(facts, int(0, n - 1)), add: lp(FA + int(0, 8)), pickup_status: pick(["executed", "pending", "failed"]), reason: pick(["missed", "deadline"]), detail: null }));
    return { id: 70 + i, status: chance(0.85) ? "active" : "paused", holder, original: holder, events, projection: chance(0.85) ? { days } : null };
  });
  const pickups = Array.from({ length: pick([0, 0, 1, 2]) }, () => ({ add: { id: FA + int(0, 8), name: "Waiting Add" }, drop: chance(0.6) ? pick(roster) : null, date: chance(0.8) ? dayDate(facts, int(0, n - 1)) : "2027-01-20" }));
  const active = [0, 1, 2, 3, 4, 5, 6, 11];
  const moves = Array.from({ length: int(0, 4) }, (_, i) => {
    const kind = pick(["start", "scratch", "ir_in", "ir_out", "add", "add_drop"]);
    const [a, b] = [pick(roster), pick(roster)];
    const to = kind === "ir_in" ? IR : kind === "ir_out" ? BE : pick(active);
    const adds = kind === "add" || kind === "add_drop";
    return { id: `row-${i}`, kind, moves: adds ? [] : [{ player_id: a, to_slot_id: to }, ...((kind === "start" || kind === "scratch") && a !== b ? [{ player_id: b, to_slot_id: BE }] : [])],
      transaction: adds ? { pickup: { player_id: pick(free).player_id }, drop_player_id: kind === "add_drop" ? pick(roster) : null } : null, blocked_reason: chance(0.1) ? "roster_full" : null };
  });
  const today = kinds.indexOf("today");
  const clock = pick(["10:00", "15:30", "18:59", "19:00", "23:30"]);
  const now = `${today >= 0 ? dayDate(facts, today) : "2026-12-01"}T${clock}:00`;
  const snap = (d: number) => ({ day_of_matchup: d, your_score: r1(rand() * 900), opponent_score: r1(rand() * 900), your_categories: chance(0.8) ? { pts: int(0, 9) } : null, opponent_categories: chance(0.8) ? { pts: int(0, 9) } : null });
  const desk = {
    now, sample: chance(0.1), finished, free_agents: free, lanes, pickups, protected: some(roster, 0.1), moves,
    schedules: { OKC: open.filter(() => chance(0.6)).map((d) => ({ date: `${dayDate(facts, d)}`, home: chance(0.5), opponent: "DEN", status: "scheduled" })) },
    adds: chance(0.8) ? { per: pick(["matchup", "game_day"]), limit: pick([null, 4, 7]), per_game_day: pick([null, 1]), game_days: pick([null, 7]), matchup_start: chance(0.9) ? dayDate(facts, 0) : null, matchup_end: dayDate(facts, n - 1), matchup_used: int(0, 5), season_used: int(0, 40), season_limit: pick([null, 42]) } : null,
    history: Array.from({ length: n }, (_, d) => d).filter(() => chance(0.7)).map(snap),
  };
  const later = open.filter((d) => d !== today);
  const pickOf = () => ({ player: chance(0.95) ? pick(free).player_id : FA + 99, drop: chance(0.65) ? pick(roster) : null, from: later.length && chance(0.3) ? pick(later) : null, took: null });
  const drops = facts.boards ? some(roster, chance(0.4) ? 0.15 : 0) : [];
  const choices: Choices = { staged: ask.staged, held: facts.boards ? ask.held : [], drops, add: chance(0.6) ? pickOf() : null, mode: chance(0.2) ? "best" : "espn", view_day: ask.view_day };
  const look = { add: chance(0.3) ? pickOf() : null, lane: lanes.length && chance(0.5) ? pick(lanes).id : null, matchup: chance(0.5), stats: chance(0.3) ? pick(free).player_id : null };
  return { desk, choices, look, roster, open, n };
}

const incomingFor = (player: any, replaces: number, from: number | null) => (from != null ? { player, replaces, from } : { player, replaces });

/** The desk's own state, as its memos had it. */
function deskOf(facts: any, df: any, given: Choices) {
  const rawBoards: any[] = (facts.boards ?? []).map((b: any) => b ?? undefined);
  const todayDay: number | null = facts.today_day;
  const rawToday = todayDay != null ? rawBoards[todayDay] ?? null : null;
  const rawBoard = rawToday ?? rawBoards.find((b) => !!b) ?? null;
  const source: any = facts.week.final ? pastSourceFromApi(facts.week) : withVerdicts(sourceFromApi({ week: facts.week, live: facts.live, matchup: facts.matchup, board: rawBoard, boards: facts.boards }), facts.verdicts);
  const [date, time] = df.now.split("T");
  const addFrom = M.addsCountFrom(source, rawBoard, etInstant(date, time.slice(0, 5)));
  const roster = weekRoster(source);
  const pinned = given.add ? { faId: given.add.player, replaces: given.add.drop ?? NO_DROP, from: given.add.from, held: given.add.took ?? undefined } : null;
  const { drops, mode } = given;
  const tomorrow = addFrom != null && addFrom !== todayDay ? rawBoards[addFrom] ?? null : null;
  const joins = rawToday && (tomorrow ?? rawToday);
  const joining = (id: number) => joins.players.find((p: any) => p.player_id === id);
  const paired = !pinned || pinned.replaces !== NO_DROP || !joins || M.rosterRoom(joins) > 0 ? null : drops.find((id) => !!joining(id) && joining(id).lineup_slot_id !== IR) ?? null;
  const pairedFrom = paired != null ? pinned!.from ?? addFrom : null;
  const dropFrom = addFrom ?? todayDay;
  const leaves = dropFrom == null ? [] : drops.map((id) => ({ id, from: id === paired && pairedFrom != null ? pairedFrom : dropFrom }));
  const boards: any[] = [...withoutDropped(rawBoards, leaves)];
  const played = (d: number) => source.days[d]?.kind === "past";
  let stagedByDay = { ...given.staged };
  let held = new Set(given.held.filter((d) => !!boards[d] && !played(d)));
  const derive = () => {
    const staging = boards.map((b, i) => (b ? L.normalize(b, stagedByDay[i] ?? {}) : {}));
    const beforeSend = A.lineupsBeforeSend({ boards, stagedByDay, held, played, leaves });
    const pending = boards.flatMap((b, day) => {
      if (!b) return [];
      const moves = held.has(day) ? A.heldMoves(b, beforeSend?.[day], staging[day]) : L.diff(b, staging[day]);
      return moves.length ? [{ day, moves, problems: L.validateStaged(b, staging[day]) }] : [];
    });
    return { staging, beforeSend, pending };
  };
  let d = derive();
  const first = d.pending[0]?.day ?? Infinity;
  const done = [...held].filter((x) => x < first && Object.keys(d.staging[x]).length === 0);
  if (done.length) {
    held = new Set([...held].filter((x) => !done.includes(x)));
    stagedByDay = Object.fromEntries(Object.entries(stagedByDay).filter(([x]) => !done.includes(Number(x))));
    d = derive();
  }
  // Hold a day with moves of its own that an earlier day's edit would carry over: it goes as it is shown.
  const isRaw = (b: any, lineup: any) => b.players.every((p: any) => lineup.get(p.player_id) === p.lineup_slot_id);
  boards.forEach((b, day) => {
    if (!b || played(day) || held.has(day) || !Object.keys(d.staging[day]).length || isRaw(b, d.beforeSend[day])) return;
    stagedByDay = { ...stagedByDay, [day]: A.wholeLineup(b, d.staging[day]) };
    held = new Set([...held, day]);
    d = derive();
  });
  const { staging, beforeSend, pending } = d;
  /** The lineup a day shows, as staging: its own, else the one carried into it. */
  const shown = boards.map((b, day) => (b && beforeSend[day] && !held.has(day) && !Object.keys(staging[day]).length ? L.normalize(b, Object.fromEntries(beforeSend[day])) : staging[day]));
  const board = (todayDay != null ? boards[todayDay] : undefined) ?? boards.find((b) => !!b) ?? null;
  const dayBoards = boards.map((b, i) => (b ? { board: b, staged: staging[i] } : null));
  const staged = todayDay != null ? staging[todayDay] ?? {} : {};
  const viewDay = given.view_day ?? defaultViewDay(source);
  const build = (over: any = {}) => buildWeekGrid({ source, board, staged, dayBoards, incoming: null, dropping: leaves, viewDay, mode, held, ...over });
  const base = build();
  const unstaged = build({ board: rawBoard, staged: {}, dayBoards: rawBoards.map((b) => (b ? { board: b, staged: {} } : null)), dropping: [], held: new Set() });
  const weekFor = (lv: any[], st: any, inc: any = null) => {
    const bs: any[] = [...withoutDropped(rawBoards, lv)];
    const dbs = bs.map((b, i) => (b ? { board: b, staged: L.normalize(b, st[i] ?? {}) } : null));
    return build({ board: (todayDay != null ? bs[todayDay] : undefined) ?? bs.find((b) => !!b) ?? null, staged: todayDay != null ? dbs[todayDay]?.staged ?? {} : {}, dayBoards: dbs, dropping: lv, incoming: inc }).projected.you;
  };
  const weekWith = (day: number, next: any, hold: boolean) =>
    build({ dayBoards: dayBoards.map((db, i) => (i === day ? { board: boards[day], staged: next } : db)), staged: day === todayDay ? next : staged, held: new Set([...[...held].filter((x) => x !== day), ...(hold ? [day] : [])]) }).projected.you;
  const faById = new Map<number, any>(df.free_agents.map((f: any) => [f.player_id, f]));
  const coming = (fa: any, replaces: number, from: number | null) => incomingFor(sourceFromStreamer(fa, source.days, df.schedules[fa.team] ?? null, from ?? addFrom), replaces, from ?? addFrom);
  const now = base.projected.you;
  const laneHolders = new Set<number>(df.lanes.filter((l: any) => l.status === "active").map((l: any) => l.holder.player_id));
  const protectedIds = new Set<number>(df.protected);
  const pendingPickups = df.pickups.map((p: any) => ({ add: { player_id: p.add.id, name: p.add.name }, drop: p.drop != null ? { player_id: p.drop } : null, nba_date: p.date }));
  const nameOf = (id: number) => roster.find((p: any) => p.id === id)?.name ?? `#${id}`;
  const dayLabel = (iso: string) => source.days.find((x: any) => x.date === iso)?.dow ?? iso.split("-").slice(1).map(Number).join("/");
  const dropReason = (id: number) => {
    const p = pendingPickups.find((x: any) => x.drop?.player_id === id);
    return dropBlockedReason({ player: { id, name: nameOf(id) }, board: rawToday, laneHolders, protectedIds, scheduled: p ? { add: p.add.name, day: dayLabel(p.nba_date) } : null, pinnedDrops: pinned?.replaces === id, demo: df.sample, afterTip: addFrom != null, tomorrow: addFrom != null ? rawBoards[addFrom] ?? null : null });
  };
  const choices: Choices = { ...given, staged: stagedByDay, held: [...held].sort((a, b) => a - b) };
  return { facts, df, choices, rawBoards, todayDay, rawToday, tomorrow, rawBoard, source, addFrom, roster, pinned, drops, mode, paired, dropFrom, leaves, boards, played, held, stagedByDay, staging, shown, isRaw, beforeSend, pending, board, build, base, unstaged, weekFor, weekWith, faById, coming, now, laneHolders, protectedIds, pendingPickups, nameOf, dayLabel, dropReason };
}
type Desk = ReturnType<typeof deskOf>;

const fighterless = (x: any) => ({ headline: false, projected: false, ...x });
const seatId = ({ player, ...x }: any) => ({ ...x, playerId: player?.id ?? null });
const gridOut = (g: any) => ({ ...g, rows: g.rows.map(seatId), lineups: { ...g.lineups, seats: g.lineups.seats.map((day: any) => day.map((x: any) => (x ? seatId(x) : null))) } });
const byId = (a: any, b: any) => a[0] - b[0];
const stood = (days: any) => days.map((m: any) => (m ? [...m].sort(byId) : null));
/** The source as the service writes it: its sets and maps as lists by id. */
const sourceOut = (x: any) => ({
  ...x,
  onRoster: x.onRoster?.map((d: any) => (d ? [...d].sort((a: number, b: number) => a - b) : null)),
  pastLineups: x.pastLineups && { you: stood(x.pastLineups.you), opp: stood(x.pastLineups.opp) },
});
const canSit = (p: any, slot: number) => slot === BE || (p.eligible_slot_ids.includes(slot) && (slot !== IR || L.isInjured(p)));

function viewOf(d: Desk, look: any) {
  const { source, df, base, now, boards, staging, shown } = d;
  // ---- the preview ----
  const preview = look.add ? { faId: look.add.player, replaces: look.add.drop ?? NO_DROP, from: look.add.from } : d.pinned;
  const cellsOf = new Map<number, any>(df.lanes.map((l: any) => [l.id, LN.laneCells(l, source.days)]));
  const previewFa = preview ? d.faById.get(preview.faId) ?? null : null;
  let incoming: any = previewFa ? d.coming(previewFa, preview!.replaces, preview!.from) : null;
  const lane = df.lanes.find((l: any) => l.id === look.lane);
  if (!incoming && lane && lane.status === "active" && lane.projection && source.mine.some((p: any) => p.id === lane.holder.player_id)) {
    const firstOf = new Map<number, number>();
    const firstRun = (id: number, from: number) => firstOf.get(id) ?? (firstOf.set(id, from), from);
    const sourceOf = (p: any, at: number, from = firstRun(p.player_id, at)) => (d.faById.has(p.player_id) ? sourceFromStreamer(d.faById.get(p.player_id), source.days, null, from) : LN.projectedSource(p, lane.projection, source.days));
    const xs = LN.laneStretches(lane.projection, lane.holder.player_id, source.days, sourceOf, LN.passedDates(cellsOf.get(lane.id), source.days));
    incoming = xs.length ? xs : null;
  }
  const grid = incoming ? d.build({ incoming }) : base;
  const previewed = incoming == null ? [] : Array.isArray(incoming) ? incoming.map((x: any) => x.player) : [incoming.player];

  // ---- every move left ----
  const moves: any = {};
  boards.forEach((b, day) => {
    if (!b || !base.lineups.editable[day]) return;
    const assign = L.assignment(b, shown[day]);
    const out: any = {};
    for (const p of b.players) {
      if (p.locked) continue;
      const own = assign.get(p.player_id) ?? p.lineup_slot_id;
      const targets: any[] = [];
      for (const slot of L.eligibleTargets(b, shown[day], p.player_id)) {
        const holders = b.players.filter((x: any) => assign.get(x.player_id) === slot);
        const plans = holders.length < L.slotCapacity(b, slot) ? [{ with: null, moves: [[p.player_id, slot]] }] : holders.filter((h: any) => !h.locked && canSit(h, own)).map((h: any) => ({ with: h.player_id, moves: [[p.player_id, slot], [h.player_id, own]] }));
        const partner = L.swapPartner(b, shown[day], p.player_id, slot)?.player_id ?? null;
        if (plans[0].with !== partner) throw new Error("the menu's partner is the first trade");
        for (const plan of plans) targets.push({ slot, ...plan, gain: r1(d.weekWith(day, L.stageMoves(b, shown[day], plan.moves.map(([player_id, to_slot_id]: any) => ({ player_id, to_slot_id }))), true) - now) });
      }
      if (targets.length) out[p.player_id] = targets.sort((x, y) => x.slot - y.slot);
    }
    moves[day] = out;
  });

  // ---- the roster ----
  const rosterMoves = d.roster.map((p: any) => {
    const dropped = d.drops.includes(p.id);
    const drop_refusal = dropped ? null : d.dropReason(p.id);
    const gain = dropped || drop_refusal || d.dropFrom == null ? null : r1(d.weekFor([...d.leaves, { id: p.id, from: d.dropFrom }], unstageEverywhere(boards, d.stagedByDay, p.id, d.dropFrom)) - now);
    const stream = !df.sample && !d.rawToday ? "Stream lanes need an ESPN team." : dropped ? "He's staged to drop." : d.protectedIds.has(p.id) ? "He's protected, and a lane would drop him: unprotect him to stream his spot."
      : LN.laneRoomRefusal(df.lanes, p.id) ?? (d.rawBoard?.players.find((x: any) => x.player_id === p.id)?.lineup_slot_id === IR ? "A player on IR holds no spot to stream." : null);
    return { id: p.id, dropRefusal: drop_refusal, dropGain: gain, streamRefusal: stream };
  });

  // ---- the tray ----
  const swapGain = (fa: any, replaces: number, from: number | null) => {
    const inc = d.coming(fa, replaces, from);
    if (d.paired == null || d.todayDay == null) return d.build({ incoming: inc }).projected.you - now;
    const less = d.weekFor(d.leaves.filter((x) => x.id !== d.paired), d.stagedByDay);
    const moved = d.leaves.map((x) => (x.id === d.paired ? { id: x.id, from: from ?? d.addFrom ?? d.todayDay! } : x));
    return d.weekFor(moved, d.stagedByDay, inc) - less;
  };
  const columns = new Map<number, any>();
  const column = (day: number) => columns.get(day) ?? { day: day < 0 ? null : day, moves: [], drops: [], add: null, gain: 0, problems: [] };
  for (const p of d.pending) {
    const name = (id: number) => boards[p.day].players.find((x: any) => x.player_id === id)?.name;
    columns.set(p.day, { ...column(p.day), moves: p.moves.map((m: any) => ({ player: { id: m.player_id, name: name(m.player_id) }, from: m.from_slot_id, to: m.to_slot_id, role: L.moveRole(m) })), gain: now - d.weekWith(p.day, {}, false), problems: p.problems.map((e: any) => e.message) });
  }
  const nowColumn = d.todayDay ?? -1;
  const lone = d.drops.filter((id) => id !== d.paired);
  if (lone.length) {
    const c = column(nowColumn);
    columns.set(nowColumn, { ...c, drops: lone.map((id) => ({ id, name: d.nameOf(id) })), gain: c.gain + now - d.weekFor(d.leaves.filter((x) => !lone.includes(x.id)), d.stagedByDay), problems: [...c.problems, ...lone.map(d.dropReason).filter((x: any) => x != null)] });
  }
  const fa = d.pinned ? d.faById.get(d.pinned.faId) ?? null : null;
  const swapOut = d.pinned && d.pinned.replaces !== NO_DROP ? d.roster.find((p: any) => p.id === d.pinned!.replaces) ?? null : null;
  let landsOn: Array<string | null> = [];
  if (d.pinned && fa && (swapOut || d.pinned.replaces === NO_DROP)) {
    const { replaces, from } = d.pinned;
    const rides = d.paired != null ? { id: d.paired, name: d.nameOf(d.paired) } : null;
    const out = swapOut ? { id: swapOut.id, name: swapOut.name } : rides;
    const refusedAs = (c: any) => addDropBlockedReason({ today: d.rawToday, from, afterTip: d.addFrom != null, add: { id: fa.player_id, name: fa.name, waivers: fa.acquisition_status === "waivers" }, out, protectedIds: d.protectedIds, laneHolders: d.laneHolders, pending: d.pendingPickups, dayLabel: d.dayLabel, room: M.rosterRoom(d.tomorrow ?? d.rawToday), demo: df.sample, ...c });
    // Whoever is off tomorrow's roster already frees no spot there: said after what holds the drop.
    const gone = d.rawToday && out && from == null && d.tomorrow && !d.tomorrow.players.some((p: any) => p.player_id === out.id);
    const held = refusedAs({ demo: true, room: 1, add: { id: fa.player_id, name: fa.name, waivers: false } });
    const refusal = held ?? (gone ? `${out.name} isn't on tomorrow's roster.` : refusedAs({}));
    const lands = from ?? d.addFrom;
    const leaving = swapOut ?? (rides ? d.roster.find((p: any) => p.id === rides.id) ?? null : null);
    const numbered = d.rawBoard != null;
    const days = source.days.filter((x: any) => numbered && x.kind === "future" && x.index !== d.addFrom && fa.game_days.includes(x.index)).map((x: any) => x.index);
    if (from != null && !days.includes(from)) days.push(from);
    days.sort((a: number, b: number) => a - b);
    const day = from ?? nowColumn;
    const c = column(day);
    const gain = r1(swapGain(fa, replaces, from));
    columns.set(day, {
      ...c, gain: c.gain + gain, problems: refusal ? [...c.problems, refusal] : c.problems,
      add: { player: { id: fa.player_id, name: fa.name }, drop: out, rides: rides != null, from, lands, games: fa.game_days.filter((x: number) => lands == null || x >= lands).length,
        timing: from != null ? pickupTiming(source.days, from, leaving, source.todayIndex, d.addFrom) : null, gain, timings: [null, ...days].map((x) => ({ day: x, gain: r1(swapGain(fa, replaces, x)) })), refusal: refusal ?? null },
    });
    landsOn = [lands != null ? source.days[lands]?.date ?? null : d.rawToday?.nba_date ?? null];
  }
  const tray = [...columns.entries()].sort(([a], [b]) => a - b).map(([, c]) => ({ ...c, gain: r1(c.gain) }));

  // ---- the rest ----
  const shut = d.pending.map((p) => boards[p.day]).find((b) => b && !b.can_write);
  const todayBoard = d.todayDay != null ? boards[d.todayDay] ?? null : null;
  const todayStaging = d.todayDay != null ? staging[d.todayDay] : {};
  const rowStaged = (a: any) => (T.isTransactionAction(a) ? !a.blocked_reason && T.isAddStaged(a, d.pinned, NO_DROP) : T.isLineupAction(a) && T.isRowStaged(todayStaging, a));
  const cats = source.format === "categories" && source.categories?.length;
  const history = df.history;
  const cols = cats ? (df.finished ? R.categoryFinalRace(source.categories, grid.days, source.weekCategories) : R.categoryRace(source.categories, grid.days, history, source.weekCategories)) : [];
  const race = cats ? R.categoryRacePoints(cols) : ended(R.buildRace({ days: grid.days, you: grid.you, opp: grid.opp, now: grid.now, history }), df.finished ? source : null);
  let matchup = null;
  if (look.matchup) {
    const days = source.days.map((x: any) => matchupDay(source, grid, x.index));
    matchup = { days: days.map((x: any) => ({ ...x, bars: dayBars(x, source).map(fighterless) })), week: weekSummary(source, d.unstaged), now: d.unstaged.now, projected: d.unstaged.projected, bars: weekBars(days, source, grid).map(fighterless) };
  }
  const adds = matchupAdds(df.adds, d.pendingPickups.map((p: any) => p.nba_date), landsOn);
  const statsFa = look.stats != null ? d.faById.get(look.stats) : null;
  const best = d.mode === "espn" ? r1(d.build({ mode: "best" }).projected.you - now) : 0;
  return {
    choices: d.choices, source: sourceOut(source), grid: gridOut(grid), previewed, gains: { staged: r1(now - d.unstaged.projected.you), best, preview: incoming ? r1(grid.projected.you - now) : null }, addsFrom: d.addFrom,
    moves, roster: rosterMoves, tray, blocked: !df.sample && shut ? writeBlockedCopy(shut.write_blocked_reason) : null,
    rows: { staged: todayBoard ? df.moves.filter(rowStaged).map((a: any) => a.id) : [], together: todayBoard ? T.stageAllFold(todayBoard, todayStaging, T.unstagedLineupActions(df.moves, todayStaging)).rows.map((a: any) => a.id) : [] },
    lanes: df.lanes.map((l: any) => ({ id: l.id, cells: cellsOf.get(l.id).map((c: any) => c && { player: c.player, state: c.state, switch: c.switch, value: c.value }) })),
    adds: adds && { ...adds, room: addsRoom(adds) }, race: { ...race, columns: cols }, matchup,
    stats: statsFa ? sourceFromStreamer(statsFa, source.days, df.schedules[statsFa.team] ?? null, d.addFrom) : null,
  };
}

/** A day of the matchup, your players priced for that night and whoever counts alone in a spot leading it. */
function matchupDay(source: any, grid: any, day: number) {
  const tonight = (seat: any) => seat && { ...seat, player: { ...seat.player, avg: avgOn(seat.player, day) } };
  const seats = grid.lineups.seats.map((line: any, i: number) => (i === day ? line.map(tonight) : line));
  const out = buildMatchupDay(source, { ...grid, lineups: { ...grid.lineups, seats } }, day);
  const edgeOf = (r: any) => (!r.you?.counts === !r.opp?.counts ? r.edge : r.you?.counts ? "you" : "opp");
  return { ...out, rows: out.rows.map((r: any) => ({ ...r, edge: edgeOf(r) })) };
}

/** A race of a week that is over (`source`) ends on the official score, whatever its stored days add up to. */
function ended(race: any, source: any) {
  const [you, opp] = [source?.you.current, source?.opp.current];
  if (you == null || opp == null) return race;
  const end = { ...race.end, you: r1(you), opp: r1(opp), margin: r1(you - opp) };
  const points = [...race.points.slice(0, -1), end];
  const widest = (side: number) => points.reduce((b: any, p: any) => (p.margin * side > (b?.margin ?? 0) * side ? p : b), null);
  const days = race.days.map((d: any, i: number) => (i === race.days.length - 1 ? { ...d, margin: end.margin } : d));
  return { ...race, points, days, end, changes: R.leadChanges(points), best: { you: widest(1), opp: widest(-1) } };
}

/** The market's three asks (Market.tsx, and the desk's replace menu). */
function poolOf(d: Desk, ask: any) {
  const { source, df } = d;
  const open = M.openSpots(d.base);
  const kept = d.drops.length ? { ...source, mine: source.mine.filter((p: any) => !d.drops.includes(p.id)) } : source;
  const cheapest = (k: number) => M.dropCandidates(kept, d.board, k, d.protectedIds);
  const seasonOf = (id: number) => d.roster.find((p: any) => p.id === id)?.season ?? null;
  const avgOf = (id: number) => d.roster.find((p: any) => p.id === id)?.avg ?? null;
  const rb = d.tomorrow ?? d.rawToday ?? d.board;
  const room = M.rosterRoom(rb && d.drops.length ? { ...rb, players: rb.players.filter((p: any) => !d.drops.includes(p.player_id)) } : rb);
  const heldDrops = new Set([...d.laneHolders, ...d.pendingPickups.flatMap((p: any) => (p.drop ? [p.drop.player_id] : []))]);
  const gain = (fa: any, id: number, from: number | null) => M.gainOf(d.base, d.build({ incoming: d.coming(fa, id, from) }), id);
  const out = (g: any) => g && { drop: g.dropId === NO_DROP ? null : g.dropId, week: g.week, byDay: g.byDay };
  const priced = cheapest(7).some((id: number) => seasonOf(id) != null);
  const row = (fa: any, day: number | null, from: number | null, best: any) => ({ player: fa.player_id, worth: faValue(fa, day, from), strip: M.stripFor(fa, source.days, open, from), best });
  const answer: any = { day: null, room, open, priced, rows: [], drops: [] };
  const byGain = (day: number | null) => (a: any, b: any) => (day != null ? (b.byDay[day] ?? 0) - (a.byDay[day] ?? 0) : 0) || b.week - a.week;
  if (ask.ask === "week" || ask.ask === "day") {
    const target = ask.ask === "day" ? M.oneDayTarget(source.days, ask.day, d.addFrom) : null;
    // The browser asked its 5 candidates whether the roster is priced here, and its 7 below: one answer now.
    const tried = M.rankingDrops(cheapest(5), room, priced, heldDrops);
    answer.day = target;
    answer.rows = df.free_agents
      .map((fa: any) => row(fa, target, d.addFrom, tried.map((id: number) => gain(fa, id, null)).reduce((b: any, o: any) => M.better(b, o, target), null)))
      .sort((a: any, b: any) => (a.best && b.best ? byGain(target)(a.best, b.best) : 0))
      .map((x: any) => ({ ...x, best: out(x.best) }));
  } else if (ask.ask === "drops") {
    const fa = d.faById.get(ask.player);
    const picked = d.pinned?.faId === ask.player ? d.pinned!.replaces : null;
    const all = cheapest(7);
    const list = room > 0 ? [...all, NO_DROP] : all;
    const ids = picked != null && !list.includes(picked) ? [...list, picked] : list;
    const cost = (id: number) => (id === NO_DROP ? -Infinity : seasonOf(id) ?? avgOf(id) ?? Infinity);
    const sort = byGain(ask.day);
    answer.day = ask.day;
    answer.drops = ids.map((id: number) => gain(fa, id, ask.from)).sort(priced ? (a: any, b: any) => (cost(a.dropId) === cost(b.dropId) ? 0 : cost(a.dropId) - cost(b.dropId)) || sort(a, b) : sort).filter((o: any, i: number) => i < 6 || o.dropId === picked).map(out);
  } else {
    answer.rows = df.free_agents.map((fa: any) => row(fa, null, ask.from ?? d.addFrom, gain(fa, ask.player, ask.from))).sort((a: any, b: any) => b.best.week - a.best.week).map((x: any) => ({ ...x, best: out(x.best) }));
  }
  return answer;
}

/** What a press leaves staged, as the desk's handlers set it. */
// The board with whoever is out now, but ruled in for his game that day, back in health.
function ruled(board: any, roster: any[], day: number) {
  const cleared = new Set(roster.filter((p) => p.games[day]?.ruling && !p.games[day].out).map((p) => p.id));
  return { ...board, players: board.players.map((p: any) => (cleared.has(p.player_id) && p.lineup_slot_id !== IR ? { ...p, injury_status: null } : p)) };
}

function unstageRow(board: any, staged: any, row: any, rows: any[]) {
  const landed = (m: any) => staged[m.player_id] === m.to_slot_id;
  const mine = row.moves.filter(landed);
  const broken = (x: any) => L.validateStaged(board, x).map((e: any) => `${e.code}:${e.player_id}:${e.message}`);
  let next = L.unstageMoves(board, staged, mine);
  const others = rows.filter((r) => r.id !== row.id && T.isLineupAction(r) && landed(r.moves[0]) && !mine.some((m: any) => m.player_id === r.moves[0].player_id));
  for (const r of T.stageAllOrder(others)) {
    const tried = L.stageMoves(board, next, r.moves.filter((m: any) => m.player_id in staged && !(m.player_id in next)));
    const known = broken(next);
    const first = r.moves[0];
    if (next[first.player_id] === first.to_slot_id || broken(tried).every((k: string) => known.includes(k))) next = tried;
  }
  return next;
}

function pressed(d: Desk, act: any): { choices: Choices; changed: number[] } {
  let staged: any = { ...d.stagedByDay };
  let held = new Set(d.held);
  let drops = d.drops;
  let pinned: any = d.pinned;
  let mode = d.mode;
  let changed: number[] = [];
  // Left as an earlier day's edit has it, a day follows that edit; else it keeps this, held if one carries in.
  const setDay = (day: number, next: any) => {
    const [b, before] = [d.boards[day], d.beforeSend[day]];
    const whole = A.wholeLineup(b, next);
    const holds = held.delete(day) || !d.isRaw(b, before);
    delete staged[day];
    if (b.players.every((p: any) => whole[p.player_id] === before.get(p.player_id))) return;
    staged[day] = holds ? whole : L.normalize(b, next);
    if (holds) held.add(day);
  };
  const todayB = d.todayDay != null ? d.boards[d.todayDay] : null;
  const pin = (next: any) => {
    const back = pinned?.held;
    if (back != null && !drops.includes(back)) {
      drops = [...drops, back];
      staged = { ...unstageEverywhere(d.boards, staged, back, d.dropFrom ?? 0) };
    }
    let ref = next ? { ...next, held: undefined } : null;
    if (ref && ref.replaces !== NO_DROP && drops.includes(ref.replaces)) {
      const id = ref.replaces;
      drops = drops.filter((x) => x !== id);
      ref = { ...ref, held: id };
    }
    pinned = ref;
  };
  const b = act.day != null ? d.boards[act.day] : null;
  if (act.do === "move" && b) setDay(act.day, L.stageMoves(b, d.shown[act.day], act.moves.map(([player_id, to_slot_id]: any) => ({ player_id, to_slot_id }))));
  if (act.do === "unmove" && b) setDay(act.day, A.unstageHeld(b, d.beforeSend[act.day], d.shown[act.day], act.player));
  if (act.do === "clear") { delete staged[act.day]; held.delete(act.day); }
  const row = d.df.moves.find((r: any) => r.id === act.id);
  if ((act.do === "row" || act.do === "unrow") && row && todayB) {
    if (T.isTransactionAction(row)) { if (!row.blocked_reason) pin(act.do === "row" ? { faId: row.transaction.pickup.player_id, replaces: row.transaction.drop_player_id ?? NO_DROP, from: null } : null); }
    else if (!T.isLineupAction(row)) void 0; // A blocked row's button is off.
    else if (act.do === "row") setDay(d.todayDay!, T.stageRow(todayB, d.staging[d.todayDay!], row));
    else setDay(d.todayDay!, unstageRow(todayB, d.staging[d.todayDay!], row, d.df.moves));
  }
  if (act.do === "rows" && todayB) setDay(d.todayDay!, T.stageAllFold(todayB, d.staging[d.todayDay!], T.unstagedLineupActions(d.df.moves, d.staging[d.todayDay!])).staged);
  if (act.do === "autoslot") {
    const idle = (p: any) => !p.has_game_today || ["OUT", "O", "IL", "IL+", "SUSPENSION", "INJURY_RESERVE"].includes((p.injury_status ?? "").toUpperCase());
    const plan = act.today && { moves: act.today.map(([player_id, to_slot_id]: any) => ({ player_id, to_slot_id })) };
    const out = A.planDays({ boards: d.boards, stagedByDay: d.stagedByDay, held: d.held, played: d.played, leaves: d.leaves }, act.days, (day: number, x: any) => (day === d.todayDay ? (plan ? A.fillOpenSpots(x, L.planToStaged(x, plan), idle) : null) : A.bestDayStaging(ruled(x, weekRoster(d.source), day), d.source, day)));
    staged = out.stagedByDay; held = out.held; changed = out.changed; mode = "espn";
  }
  if (act.do === "drop" && !drops.includes(act.player) && !d.dropReason(act.player)) { staged = { ...unstageEverywhere(d.boards, staged, act.player, d.dropFrom ?? 0) }; drops = [...drops, act.player]; }
  if (act.do === "undrop") drops = drops.filter((x) => x !== act.player);
  if (act.do === "add" && (!act.pick || d.faById.has(act.pick.player))) pin(act.pick ? { faId: act.pick.player, replaces: act.pick.drop ?? NO_DROP, from: act.pick.from } : null);
  if (act.do === "sent") {
    for (const day of act.days) { delete staged[day]; held.delete(day); }
    drops = drops.filter((x) => !act.drops.includes(x));
    if (act.add) pinned = null;
  }
  if (act.do === "reset") { staged = {}; held = new Set(); drops = []; pinned = null; }
  const add = pinned ? { player: pinned.faId, drop: pinned.replaces === NO_DROP ? null : pinned.replaces, from: pinned.from, took: pinned.held ?? null } : null;
  return { choices: { staged, held: [...held].sort((x, y) => x - y), drops, add, mode, view_day: d.choices.view_day }, changed };
}

// A week with no days has no desk: the page says there is no matchup.
const weeks = JSON.parse(await Bun.file(weeksArg).text()).filter((w: any) => w.request.facts.week.days.length);
const cases = weeks.map(({ request: { facts, ask } }: any) => {
  const { desk, choices, look, roster, open, n } = scenario(facts, ask);
  const d = deskOf(facts, desk, choices);
  const slots = [0, 1, 2, 3, 4, 5, 6, 11, 11, 12, 12, 13];
  const free = desk.free_agents.map((f: any) => f.player_id);
  const day = () => (open.length ? pick(open) : 0);
  const todayMoves = () => (chance(0.8) ? some(roster, 0.2).map((id) => [id, pick(slots)]) : null);
  const acts = [
    { do: "move", day: day(), moves: some(roster, 0.15).map((id) => [id, pick(slots)]) }, { do: "unmove", day: day(), player: pick(Object.keys(d.stagedByDay[day()] ?? { [pick(roster)]: 0 }).map(Number)) }, { do: "clear", day: day() },
    ...desk.moves.flatMap((r: any) => [{ do: "row", id: r.id }, { do: "unrow", id: r.id }]), { do: "rows" }, { do: "autoslot", days: chance(0.5) ? open : [day()], today: todayMoves() },
    { do: "drop", player: pick(roster) }, { do: "undrop", player: pick(choices.drops.length ? choices.drops : roster) }, { do: "add", pick: null },
    { do: "add", pick: { player: pick(free), drop: pick(choices.drops.length ? choices.drops : roster), from: null, took: null } }, { do: "sent", days: some(open, 0.4), drops: some(choices.drops, 0.5), add: chance(0.5) }, { do: "reset" },
  ];
  const asks = [{ ask: "week" }, { ask: "day", day: int(0, n - 1) }, { ask: "drops", player: chance(0.5) && d.pinned && free.includes(d.pinned.faId) ? d.pinned.faId : pick(free), day: chance(0.3) ? int(0, n - 1) : null, from: chance(0.3) ? day() : null }, { ask: "replace", player: pick(roster), from: chance(0.3) ? day() : null }];
  // Released days are the choices' own before a press, so every act starts from the settled ones.
  return { facts, desk, choices, look, view: viewOf(d, look), acts: acts.map((act) => ({ act, ...pressed(d, act) })), asks: asks.map((ask) => ({ ask, answer: poolOf(d, ask) })) };
});
await Bun.write(outArg ?? "/tmp/desk.json", JSON.stringify(cases));
console.log(`wrote ${cases.length} desks`);
