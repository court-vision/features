// The macro parity fixture (macro_parity.json.gz): the terminal's macros (`@fa:N`, `@worst`, `@out`,
// `@idle`, `@bench`, `@opp`) answered by the web pane's own `macroOf` (components/week/terminal-writes.ts)
// on the desks gen_desk.ts made, with the team reader's state wired as components/week/terminal-team.tsx
// wires it: the week as ESPN holds it, nothing staged. Run from a frontend checkout that still answers
// the macros in the browser (main before the terminal's step 2d):
//   FRONTEND=$PWD bun ../features/fantasy/tests/fixtures/gen_week.ts 120 41 /tmp/week.json
//   FRONTEND=$PWD bun ../features/fantasy/tests/fixtures/gen_desk.ts /tmp/week.json 41 /tmp/desk.json
//   FRONTEND=$PWD bun ../features/fantasy/tests/fixtures/gen_macros.ts /tmp/desk.json 41 /tmp/macros.json 30
//   gzip -9n < /tmp/macros.json > ../features/fantasy/tests/fixtures/macro_parity.json.gz
// The last argument keeps that many weeks (the fixture keeps 30); leave it off for all of them.
// `macroOf` isn't exported, so this reads it from a copy of its module that exports it, made beside it
// and removed after.
import { rm } from "node:fs/promises";

const FE = process.env.FRONTEND ?? process.cwd();
const lib = (name: string) => import(`${FE}/src/lib/${name}`);
const { sourceFromApi, sourceFromStreamer } = await lib("week-source");
const { withVerdicts } = await lib("availability");
const { buildWeekGrid, weekRoster, defaultViewDay } = await lib("week-grid");
const { withoutDropped, dropBlockedReason } = await lib("drops");
const M = await lib("market");
const { etInstant } = await lib("local-time");

const WRITES = `${FE}/src/components/week/terminal-writes.ts`;
const COPY = `${FE}/src/components/week/terminal-writes.macro-parity.ts`;
await Bun.write(COPY, (await Bun.file(WRITES).text()).replace("\nfunction macroOf(", "\nexport function macroOf("));
let macroOf: (x: any, m: any, day: number | null) => any;
try {
  ({ macroOf } = await import(COPY));
} finally {
  await rm(COPY, { force: true });
}

const [, , desksArg, seedArg, outArg, weeksArg] = process.argv;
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
const r1 = (n: number) => Math.round(n * 10) / 10;
const NO_DROP = -1;
const BASE_POSITIONS = ["PG", "SG", "SF", "PF", "C"];
const positionsOf = (eligible: readonly number[]) => BASE_POSITIONS.filter((_, i) => eligible.includes(i)).join("/") || null;
const ZONES = ["America/New_York", "America/Chicago", "America/Los_Angeles", "Asia/Tokyo", "Pacific/Honolulu"];

/** More free agents for some desks, past the 40 `@fa` weighs: new ids, the desk's own kinds of values. */
function pool(desk: any, open: number[]) {
  const free = [...desk.free_agents];
  if (!chance(0.35)) return free;
  for (let i = free.length; i < int(41, 50); i++) {
    const game_days = open.filter(() => chance(0.5));
    free.push({
      player_id: 950_000 + i, nba_player_id: chance(0.9) ? 1_950_000 + i : null, name: `Pool Agent${i}`, team: pick(["OKC", "BOS", "UTA"]),
      valid_positions: pick([["PG"], ["SG", "SF", "G", "UT"], ["PF", "C"], ["C"], ["SF"], []]), injury_status: pick([null, null, "OUT", "DAY_TO_DAY"]),
      acquisition_status: pick(["free_agent", "free_agent", "waivers"]), avg_points_last_n: chance(0.8) ? r1(rand() * 45) : null, avg_points_season: r1(rand() * 40),
      game_days, live_values: chance(0.6) ? game_days.map(() => r1(rand() * 45)) : null, games_remaining: game_days.length,
    });
  }
  return free;
}

/** What the terminal's team reader holds of a team (terminal-team.tsx), as `macroOf` reads it. */
function shellOf(facts: any, df: any, streamers: any[], tz: string) {
  const rawBoards: any[] = (facts.boards ?? []).map((b: any) => b ?? undefined);
  const todayDay: number | null = facts.today_day;
  const rawToday = todayDay != null ? rawBoards[todayDay] ?? null : null;
  const rawBoard = rawToday ?? rawBoards.find((b) => !!b) ?? null;
  const source: any = withVerdicts(sourceFromApi({ week: facts.week, live: facts.live, matchup: facts.matchup, board: rawBoard, boards: facts.boards }), facts.verdicts);
  const roster = weekRoster(source);
  const [date, time] = df.now.split("T");
  const addFrom = M.addsCountFrom(source, rawBoard, etInstant(date, time.slice(0, 5)));
  const dayBoards = rawBoards.map((b) => (b ? { board: b, staged: {} } : null));
  const viewDay = defaultViewDay(source);
  const build = (over: any = {}) =>
    buildWeekGrid({ source, board: rawBoard, staged: {}, dayBoards, incoming: null, dropping: [], viewDay, mode: "espn", held: new Set(), ...over });
  const weekWith = (incoming: any = null) => {
    const bs: any[] = [...withoutDropped(rawBoards, [])];
    const dbs = bs.map((b) => (b ? { board: b, staged: {} } : null));
    const b0 = (todayDay != null ? bs[todayDay] : undefined) ?? bs.find((b) => !!b) ?? null;
    return build({ board: b0, staged: {}, dayBoards: dbs, dropping: [], incoming }).projected.you;
  };
  const weekNow = weekWith();
  const faGain = (fa: any, replaces: number, from: number | null = null) => {
    const at = from ?? addFrom;
    const player = sourceFromStreamer(fa, source.days, null, at);
    return weekWith(at != null ? { player, replaces, from: at } : { player, replaces }) - weekNow;
  };
  // The anchor's day numbers (`periodMapper`): today's board, which the reader always holds.
  const numbered = rawBoards.some((b) => b?.scoring_period_id != null);
  const schedulable = (day: number) => source.days[day]?.kind === "future" && numbered && day !== addFrom;
  const pending = df.pickups.map((p: any) => ({ add: { player_id: p.add.id, name: p.add.name }, drop: p.drop != null ? { player_id: p.drop } : null, nba_date: p.date }));
  const pickupDayLabel = (iso: string) => source.days.find((x: any) => x.date === iso)?.dow ?? iso.split("-").slice(1).map(Number).join("/");
  const laneHolders = new Set<number>(df.lanes.filter((l: any) => l.status === "active").map((l: any) => l.holder.player_id));
  const protectedIds = new Set<number>(df.protected);
  const dropReason = (id: number) => {
    const p = pending.find((x: any) => x.drop?.player_id === id);
    return dropBlockedReason({
      player: { id, name: roster.find((x: any) => x.id === id)?.name ?? `#${id}` }, board: rawToday, laneHolders, protectedIds,
      scheduled: p ? { add: p.add.name, day: pickupDayLabel(p.nba_date) } : null, pinnedDrops: false, demo: df.sample,
      afterTip: addFrom != null, tomorrow: addFrom != null ? rawBoards[addFrom] ?? null : null,
    });
  };
  const faById = new Map<number, any>(streamers.map((f) => [f.player_id, f]));
  const players = [
    ...[...source.mine, ...(source.arriving ?? [])].map((p: any) => ({ name: p.name, team: p.team, pos: positionsOf(p.eligible), nbaId: p.nbaId, espnId: p.id, where: "roster" })),
    ...source.opponents.map((p: any) => ({ name: p.name, team: p.team ?? null, pos: null, nbaId: p.nbaId ?? null, espnId: p.id, where: "opp" })),
    ...[...faById.values()].map((f: any) => ({
      name: f.name, team: f.team, pos: f.valid_positions.filter((v: string) => BASE_POSITIONS.includes(v)).join("/") || null, nbaId: f.nba_player_id, espnId: f.player_id, where: "fa",
    })),
  ];
  return { source, rawBoards, todayDay, addFrom, lineup: { loading: false }, schedulable, dropReason, roster, players, faById, streamers, marketReady: true, faGain, tz };
}

const NAMES = ["fa", "worst", "out", "idle", "bench", "opp"];
// The terminal reads the week under way, never a finished one.
const desks = JSON.parse(await Bun.file(desksArg).text()).filter((c: any) => !c.facts.week.final && !c.desk.finished);
const cases = desks.slice(0, Number(weeksArg ?? Infinity)).map(({ facts, desk: { moves, history, ...desk } }: any) => {
  const n = facts.week.days.length;
  const open = facts.week.days.filter((d: any) => d.day_type !== "past").map((d: any) => d.day_index);
  const streamers = pool(desk, open);
  const asks = NAMES.flatMap((name) =>
    [null, int(0, n - 1), open.length ? pick(open) : null].map((day) => {
      const count = name === "fa" ? (chance(0.4) ? null : int(1, 25)) : null;
      const tz = pick(ZONES);
      const ask = { name, n: count, day, tz };
      const answer = macroOf(shellOf(facts, desk, streamers, tz), { name, n: count ?? undefined, word: `@${name}` }, day);
      return { ask, answer };
    })
  );
  return { facts, desk, pool: streamers, asks };
});
await Bun.write(outArg ?? "/tmp/macros.json", JSON.stringify(cases));
const answered = cases.flatMap((c: any) => c.asks).filter((a: any) => "picks" in a.answer && a.answer.picks.length).length;
console.log(`wrote ${cases.length} weeks, ${cases.length * NAMES.length * 3} asks (${answered} name someone)`);
