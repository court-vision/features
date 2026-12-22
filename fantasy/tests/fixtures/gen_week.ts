// The week parity fixture (week_parity.json.gz): random weeks run through the Week desk's own
// TypeScript (sourceFromApi, withVerdicts, buildWeekGrid, the terminal's teamWeekOf), wired as
// fantasy::week::answer wires them. Run from a frontend checkout:
//   cd frontend && FRONTEND=$PWD bun ../features/fantasy/tests/fixtures/gen_week.ts 40 7 /tmp/week.json
//   gzip -9 -c /tmp/week.json > ../features/fantasy/tests/fixtures/week_parity.json.gz
// Its first two arguments are the number of weeks and the seed.
const FE = process.env.FRONTEND ?? "../frontend";
const { sourceFromApi } = await import(`${FE}/src/lib/week-source`);
const { withVerdicts } = await import(`${FE}/src/lib/availability`);
const { buildWeekGrid } = await import(`${FE}/src/lib/week-grid`);
const { normalize } = await import(`${FE}/src/lib/lineup-editor`);
const { withoutDropped } = await import(`${FE}/src/lib/drops`);
const { teamWeekOf } = await import(`${FE}/src/components/week/terminal-week`);
const { shellDays } = await import(`${FE}/src/lib/terminal`);

const [, , countArg, seedArg, outArg] = process.argv;
const COUNT = Number(countArg ?? 50);
let seed = Number(seedArg ?? 1);
function rand() {
  seed |= 0;
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const chance = (p: number) => rand() < p;
const int = (a: number, b: number) => a + Math.floor(rand() * (b - a + 1));
const pick = <T,>(xs: readonly T[]): T => xs[Math.floor(rand() * xs.length)];
const shuffle = <T,>(xs: T[]): T[] => {
  const a = [...xs];
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(rand() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]];
  }
  return a;
};
const r1 = (x: number) => Math.round(x * 100) / 100;

const POS = ["PG", "SG", "SF", "PF", "C"];
const DOW = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const TEAMS = ["LAL", "BOS", "SAS", "HOU", "NYK", "OKC", "DEN", "MIA"];
const INJ = [null, null, null, "ACTIVE", "OUT", "DAY_TO_DAY", "QUESTIONABLE", "SUSPENSION", "O", "INJURY_RESERVE"];
const PRESETS = [
  [[0, 1], [1, 1], [2, 1], [3, 1], [4, 1], [5, 1], [6, 1], [11, 3], [12, 3], [13, 1]],
  [[0, 1], [1, 1], [2, 1], [3, 1], [4, 2], [11, 4], [12, 4], [13, 2]],
  [[5, 2], [6, 2], [4, 1], [11, 2], [12, 2], [13, 1]],
];
const SLOT_NAMES: Record<number, string> = { 0: "PG", 1: "SG", 2: "SF", 3: "PF", 4: "C", 5: "G", 6: "F", 11: "UT", 12: "BE", 13: "IR", 14: "Slot 14" };

function slotsOf(pos: string[]): number[] {
  const ids = new Set<number>();
  for (const p of pos) ids.add(POS.indexOf(p));
  if (ids.has(0) || ids.has(1)) ids.add(5);
  if (ids.has(2) || ids.has(3)) ids.add(6);
  ids.add(11);
  return [...ids].sort((a, b) => a - b);
}

function dateOf(i: number, start: number) {
  const d = new Date(Date.UTC(2026, 11, start + i));
  return { date: d.toISOString().slice(0, 10), dow: DOW[d.getUTCDay()] };
}

interface P { id: number; nba: number | null; name: string; team: string; pos: string[]; avg: number }
function person(id: number): P {
  const pos = shuffle(POS).slice(0, int(1, 3));
  return { id, nba: chance(0.9) ? id + 500000 : null, name: `Player ${id}`, team: pick(TEAMS), pos, avg: r1(5 + rand() * 45) };
}

function scenario(k: number) {
  const n = pick([7, 7, 7, 7, 3, 10]);
  const start = int(1, 20);
  const shape = pick(["mid", "mid", "mid", "mid", "future", "past"]);
  const today = shape === "mid" ? int(0, n - 1) : null;
  const kindOf = (i: number) => (shape === "past" ? "past" : shape === "future" ? "future" : i < today! ? "past" : i === today ? "today" : "future");
  const days = Array.from({ length: n }, (_, i) => ({ i, ...dateOf(i, start), kind: kindOf(i) }));
  const preset = pick(PRESETS);
  const slotDefs = preset.map(([slot_id, count]) => ({ slot_id, slot: SLOT_NAMES[slot_id], count }));
  const activeCount = preset.filter(([s]) => s <= 11).reduce((a, [, c]) => a + c, 0);

  const mine = Array.from({ length: int(10, 15) }, (_, j) => person(1000 + k * 100 + j));
  const theirs = Array.from({ length: int(10, 15) }, (_, j) => person(2000 + k * 100 + j));
  // Some of mine leave before today (gone), some join on a later day (arriving).
  const leftAt = new Map<number, number>();
  const joinAt = new Map<number, number>();
  for (const p of mine) {
    if (chance(0.08)) leftAt.set(p.id, int(1, n - 1));
    else if (chance(0.08)) joinAt.set(p.id, int(1, n - 1));
  }
  const onDay = (p: P, i: number) => (leftAt.get(p.id) ?? Infinity) > i && (joinAt.get(p.id) ?? -1) <= i;
  const hasGame = new Map<string, boolean>();
  const game = (p: P, i: number) => {
    const key = `${p.team}|${i}`;
    if (!hasGame.has(key)) hasGame.set(key, chance(0.55));
    return hasGame.get(key)!;
  };
  const oppOf = (p: P, i: number) => `${pick(["vs", "@"])} ${TEAMS[(TEAMS.indexOf(p.team) + i + 1) % TEAMS.length]}`;
  const tipOf = () => pick(["19:00", "19:30", "20:00", "22:00", "13:00", null]);
  const injOf = new Map<number, string | null>();
  for (const p of [...mine, ...theirs]) injOf.set(p.id, pick(INJ));
  const boardsOn = chance(0.85);
  const roster_source = pick(["snapshot", "provider_history", "current", "snapshot"]);

  // A seating for a day: each active slot from eligible players, injured to IR, the rest BE.
  const seat = (players: P[]) => {
    const out = new Map<number, number>();
    const free = shuffle(players);
    for (const [slot, count] of preset) {
      if (slot > 11) continue;
      for (let c = 0; c < count; c++) {
        const at = free.findIndex((p) => !out.has(p.id) && slotsOf(p.pos).includes(slot) && chance(0.85));
        if (at >= 0) out.set(free[at].id, slot);
      }
    }
    for (const p of players) if (!out.has(p.id)) out.set(p.id, chance(0.08) ? 13 : chance(0.03) ? 14 : 12);
    return out;
  };

  // Most weeks ESPN carries a day's lineup into the next (so a staged day carries too); a day
  // with its own edit is seated afresh, newcomers on the bench.
  const carries = chance(0.7);
  let lastSeating: Map<number, number> | null = null;
  const boardFor = (i: number) => {
    const ps = mine.filter((p) => onDay(p, i));
    const before = lastSeating;
    const seating = carries && before && chance(0.75) ? new Map(ps.map((p) => [p.id, before.get(p.id) ?? 12])) : seat(ps);
    lastSeating = seating;
    const d = days[i];
    return {
      nba_date: chance(0.95) ? d.date : days[(i + 1) % n].date,
      scoring_period_id: 40 + i,
      slot_counts: Object.fromEntries(preset.map(([s, c]) => [String(s), c])),
      slots: slotDefs,
      players: ps.map((p) => {
        const g = game(p, i);
        return {
          player_id: p.id,
          nba_player_id: p.nba,
          name: p.name,
          team: p.team,
          lineup_slot_id: seating.get(p.id)!,
          eligible_slot_ids: [...slotsOf(p.pos), 12, 13],
          injured: chance(0.05),
          injury_status: injOf.get(p.id),
          has_game_today: g,
          opponent: g ? oppOf(p, i) : null,
          game_time_et: g ? tipOf() : null,
          locked: d.kind === "today" && chance(0.15),
          avg_points: p.avg,
          live_season: chance(0.8) ? r1(p.avg * (0.8 + rand() * 0.4)) : null,
          live_night: g && chance(0.8) ? r1(p.avg * (0.5 + rand())) : null,
        };
      }),
    };
  };
  const boards = boardsOn ? days.map((d) => (d.kind === "past" || chance(0.1) ? null : boardFor(d.i))) : undefined;

  const pastEntry = (p: P, i: number, slot: number | null) => {
    const had = game(p, i);
    const played = had && chance(0.9);
    const fpts = played ? r1(rand() * 60) : null;
    return {
      player_id: p.id,
      nba_player_id: p.nba,
      name: p.name,
      team: p.team,
      position: p.pos.join(", "),
      had_game: had,
      lineup_slot_id: slot,
      injury_status: injOf.get(p.id),
      fpts,
      ...(fpts != null ? { pts: int(0, 40), reb: int(0, 15), ast: int(0, 12), stl: int(0, 4), blk: int(0, 4), tov: int(0, 5), min: chance(0.9) ? int(10, 40) : null, fgm: int(0, 15), fga: int(0, 25), fg3m: int(0, 6), ftm: int(0, 10), fta: int(0, 12) } : {}),
    };
  };
  const futureEntry = (p: P, i: number) => {
    const g = game(p, i);
    return { player_id: p.id, nba_player_id: p.nba, name: p.name, team: p.team, position: p.pos.join(", "), has_game: g, opponent: g ? oppOf(p, i) : null, game_time_et: g ? tipOf() : null, injured: false, injury_status: injOf.get(p.id) };
  };
  const dayTeam = (side: P[], i: number, name: string, isMine: boolean) => {
    const d = days[i];
    const ps = side.filter((p) => (isMine ? onDay(p, i) : true));
    if (d.kind === "past") {
      const seating = seat(ps);
      const src = roster_source;
      return {
        team_name: name,
        total_fpts: chance(0.8) ? r1(rand() * 300) : null,
        roster: ps.map((p) => pastEntry(p, i, src === "current" ? null : seating.get(p.id)!)),
        roster_source: src,
      };
    }
    return { team_name: name, total_fpts: null, roster: ps.map((p) => futureEntry(p, i)), roster_source: "current" };
  };
  const week = {
    matchup_period: 9,
    days: shuffle(days).map((d) => ({
      date: d.date,
      day_type: d.kind,
      day_of_week: d.dow,
      day_index: d.i,
      your_team: dayTeam(mine, d.i, "Paint Beasts", true),
      opponent_team: dayTeam(theirs, d.i, "Rim Runners", false),
    })),
  };

  const liveStats = () => {
    const st = pick([1, 2, 2, 3]);
    return {
      live_fpts: r1(rand() * 50), live_pts: int(0, 30), live_reb: int(0, 12), live_ast: int(0, 10), live_stl: int(0, 3), live_blk: int(0, 3), live_tov: int(0, 4), live_min: int(0, 36),
      live_fgm: int(0, 12), live_fga: int(0, 20), live_fg3m: int(0, 5), live_ftm: int(0, 8), live_fta: int(0, 9),
      game_status: st, period: chance(0.9) ? int(1, 6) : null, game_clock: pick(["PT04M12.00S", "7:05", "PT11M59.50S", "", null, "0:00", "Halftime"]),
    };
  };
  const todayIdx = today ?? 0;
  const rowsFor = (side: P[], isMine: boolean, withLive: boolean) => ({
    team_name: isMine ? "Paint Beasts" : "Rim Runners",
    team_id: isMine ? 7 : 8,
    current_score: chance(0.9) ? r1(rand() * 900) : null,
    projected_score: 0,
    roster: side
      .filter((p) => (isMine ? onDay(p, todayIdx) || chance(0.2) : true))
      .map((p) => ({
        player_id: p.id,
        nba_player_id: p.nba,
        name: p.name,
        team: p.team,
        position: p.pos.join(", "),
        lineup_slot: pick(["PG", "SG", "UT", "BE", "IR", "BN", "C"]),
        avg_points: p.avg,
        projected_points: 0,
        games_remaining: 3,
        injured: false,
        injury_status: injOf.get(p.id),
        ...(withLive && chance(0.6) ? { live: { nba_player_id: p.nba ?? 0, ...liveStats() } } : {}),
      })),
  });
  const comparison = chance(0.3) ? { items: [{ key: "pts", label: "PTS", you: 100, opp: 90, winner: "you", higher_is_better: true, is_rate: false }], wins: 1, losses: 0, ties: 0 } : null;
  const live = chance(0.7)
    ? {
        your_team: rowsFor(mine, true, true),
        opponent_team: rowsFor(theirs, false, true),
        game_date: today != null ? (chance(0.85) ? days[today].date : days[Math.max(0, today - 1)].date) : days[0].date,
        scoring_format: chance(0.2) ? "categories" : "points",
        category_comparison: comparison,
      }
    : null;
  const matchup = !live && chance(0.6) ? { your_team: rowsFor(mine, true, false), opponent_team: rowsFor(theirs, false, false), scoring_format: "points", category_comparison: comparison } : null;

  const verdicts: any[] = [];
  for (const p of [...mine, ...theirs]) {
    if (p.nba == null || !chance(0.3)) continue;
    for (const d of days) {
      if (d.kind === "past" || !chance(0.5)) continue;
      verdicts.push({ nba_player_id: p.nba, game_date: d.date, verdict: pick(["out", "doubtful", "questionable", "day_to_day", "probable", "available"]), decided_by: pick(["nba_report", null]), reason: pick(["Left Ankle; Sprain", null]), expected_return: null, changed_at: "2026-12-14T21:00:00Z" });
    }
  }
  const today_day = boardsOn && today != null && chance(0.9) ? today : chance(0.5) ? null : int(0, n - 1);

  // ---- the what-ifs ----
  const unplayed = days.filter((d) => d.kind !== "past").map((d) => d.i);
  const staged: Record<number, Record<number, number>> = {};
  if (boards && chance(0.5)) {
    for (const i of unplayed) {
      const b = boards[i];
      if (!b || !chance(0.5)) continue;
      const s: Record<number, number> = {};
      for (const p of shuffle(b.players).slice(0, int(1, 3))) s[p.player_id] = pick([...p.eligible_slot_ids]);
      staged[i] = s;
    }
  }
  const dropping: Array<{ id: number; from: number }> = [];
  if (chance(0.3)) for (const p of shuffle(mine).slice(0, int(1, 2))) dropping.push({ id: p.id, from: pick(unplayed.length ? unplayed : [0]) });
  const incoming: any[] = [];
  if (chance(0.4)) {
    const replaces = pick(mine).id;
    const stretches = chance(0.4) ? 2 : 1;
    for (let s = 0; s < stretches; s++) {
      const fa = person(3000 + k * 10 + s);
      const firstDay = unplayed.length ? pick(unplayed) : 0;
      incoming.push({
        player: {
          id: fa.id, name: fa.name, team: fa.team, nbaId: fa.nba, avg: fa.avg,
          ...(chance(0.5) ? { dayAvg: days.map((d) => (d.kind !== "past" && chance(0.7) ? r1(fa.avg * (0.5 + rand())) : null)) } : {}),
          injury: injOf.get(fa.id) ?? null,
          eligible: slotsOf(fa.pos),
          games: days.map((d) => (d.kind === "past" || !game(fa, d.i) ? null : { opp: chance(0.8) ? oppOf(fa, d.i) : null, time: null, status: "scheduled", fpts: null, clock: null, remaining: 1, out: chance(0.1) })),
        },
        replaces,
        ...(stretches === 2 ? (s === 0 ? { from: firstDay, until: Math.min(n, firstDay + 2) } : { from: Math.min(n - 1, firstDay + 2) }) : chance(0.5) ? { from: firstDay } : {}),
      });
    }
  }
  const held = boards && chance(0.2) ? unplayed.filter(() => chance(0.4)) : [];
  const mode = chance(0.3) ? "best" : "espn";
  const view_day = chance(0.6) ? int(0, n - 1) : null;

  const facts = { week, live, matchup, boards, today_day, verdicts };
  const ask = { view_day, mode, staged, dropping, incoming, held };
  const terminal = chance(0.7) ? { team_id: 7, team_name: "Paint Beasts", tz: pick(["America/Chicago", "Europe/Paris", "America/Los_Angeles", "America/New_York", "Asia/Tokyo"]) } : null;
  return { facts, ask, terminal };
}

const BASE = ["PG", "SG", "SF", "PF", "C"];
const positionsOf = (eligible: number[]) => BASE.filter((_, i) => eligible.includes(i)).join("/") || null;

function expectedOf({ facts, ask, terminal }: any) {
  const raw: any[] = facts.boards ?? [];
  const anchor = (bs: any[]) => (facts.today_day != null ? bs[facts.today_day] ?? null : null) ?? bs.find((b) => !!b) ?? null;
  const src = withVerdicts(
    sourceFromApi({ week: facts.week, live: facts.live, matchup: facts.matchup, board: anchor(raw), boards: facts.boards }),
    facts.verdicts
  );
  const bs = withoutDropped(raw, ask.dropping) as any[];
  const dbs = bs.map((b, i) => (b ? { board: b, staged: normalize(b, ask.staged[i] ?? {}) } : null));
  const b0 = anchor(bs);
  const st0 = facts.today_day != null ? dbs[facts.today_day]?.staged ?? {} : {};
  const viewDay = ask.view_day ?? (src.todayIndex ?? (src.days.length > 0 && src.days.every((d) => d.kind === "past") ? src.days.length - 1 : 0));
  const grid = buildWeekGrid({
    source: src,
    board: b0,
    staged: st0,
    dayBoards: dbs,
    incoming: ask.incoming.length ? ask.incoming : null,
    dropping: ask.dropping,
    viewDay,
    mode: ask.mode,
    held: new Set(ask.held),
  });
  const source = {
    ...src,
    pastLineups: src.pastLineups && { you: src.pastLineups.you.map((m) => (m ? [...m.entries()] : null)), opp: src.pastLineups.opp.map((m) => (m ? [...m.entries()] : null)) },
    onRoster: src.onRoster?.map((s) => (s ? [...s] : null)),
  };
  const out = {
    ...grid,
    rows: grid.rows.map(({ player, ...r }) => ({ ...r, playerId: player?.id ?? null })),
    lineups: { ...grid.lineups, seats: grid.lineups.seats.map((day) => day.map((s) => (s ? (({ player, ...rest }) => ({ ...rest, playerId: player.id }))(s) : null))) },
  };
  let term = undefined;
  if (terminal) {
    const players = [
      ...[...src.mine, ...(src.arriving ?? [])].map((p) => ({ name: p.name, team: p.team, pos: positionsOf(p.eligible), nbaId: p.nbaId, espnId: p.id, where: "roster" })),
      ...src.opponents.map((p) => ({ name: p.name, team: p.team ?? null, pos: null, nbaId: p.nbaId ?? null, espnId: p.id, where: "opp" })),
    ];
    term = teamWeekOf({ teamId: terminal.team_id, teamName: terminal.team_name, source: src, grid, days: shellDays(src.days), players, marketReady: false, tz: terminal.tz });
  }
  return { source, grid: out, ...(term ? { terminal: term } : {}) };
}

const cases = [];
for (let k = 0; k < COUNT; k++) {
  const request = scenario(k);
  cases.push({ request, expected: expectedOf(request) });
}
// Edges random weeks don't reach: a week with no days read (a roster and nothing else), with
// and without a board, and with its own day 0 asked back.
for (const [withBoard, view] of [[false, null], [true, null], [true, 0]] as const) {
  const request: any = scenario(0);
  request.facts = { ...request.facts, week: { ...request.facts.week, days: [] }, boards: withBoard ? request.facts.boards : [], today_day: null, verdicts: [] };
  request.ask = { ...request.ask, view_day: view, staged: {}, held: [], dropping: [], incoming: [] };
  cases.push({ request, expected: expectedOf(request) });
}
await Bun.write(outArg ?? "/tmp/weekparity/cases.json", JSON.stringify(cases));
console.log(`wrote ${cases.length} cases`);
