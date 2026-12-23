// The plan parity fixture (plan_parity.json.gz): the terminal's writes (`swap`, `start`, `bench`, `drop`,
// `add`) planned by the web pane's own `planWrite` (components/week/terminal-writes.ts) on the desks
// gen_desk.ts made, with the team reader's state wired as components/week/terminal-team.tsx wires it: the
// week as ESPN holds it, nothing staged. Run from a frontend checkout that still plans the writes in the
// browser (main before the terminal's step 2d):
//   FRONTEND=$PWD bun ../features/fantasy/tests/fixtures/gen_plans.ts /tmp/desk.json 41 /tmp/plans.json 30
//   gzip -9n < /tmp/plans.json > ../features/fantasy/tests/fixtures/plan_parity.json.gz
// The last argument keeps that many weeks (the fixture keeps 30); leave it off for all of them. Each
// board gets a roster version (`v<day>`), which a lineup write names and the desks don't carry.
// `planWrite` isn't exported, so this reads it from a copy of its module that exports it, made beside it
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
const COPY = `${FE}/src/components/week/terminal-writes.plan-parity.ts`;
await Bun.write(COPY, (await Bun.file(WRITES).text()).replace("\nfunction planWrite(", "\nexport function planWrite("));
let planWrite: (x: any, read: any, op: any, day: number | null) => any;
try {
  ({ planWrite } = await import(COPY));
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
const BASE_POSITIONS = ["PG", "SG", "SF", "PF", "C"];
const positionsOf = (eligible: readonly number[]) => BASE_POSITIONS.filter((_, i) => eligible.includes(i)).join("/") || null;
const ZONES = ["America/New_York", "America/Chicago", "America/Los_Angeles", "Asia/Tokyo", "Pacific/Honolulu"];
const TEAMS = ["Paint Beasts", "Rim Runners", "Spurs of the Moment"];

/** What the terminal's team reader holds of a team (terminal-team.tsx), as `planWrite` reads it. */
function shellOf(facts: any, df: any, streamers: any[], tz: string, teamName: string) {
  const rawBoards: any[] = (facts.boards ?? []).map((b: any) => b ?? undefined);
  const todayDay: number | null = facts.today_day;
  const rawToday = todayDay != null ? rawBoards[todayDay] ?? null : null;
  const rawBoard = rawToday ?? rawBoards.find((b) => !!b) ?? null;
  const source: any = withVerdicts(sourceFromApi({ week: facts.week, live: facts.live, matchup: facts.matchup, board: rawBoard, boards: facts.boards }), facts.verdicts);
  const roster = weekRoster(source);
  const [date, time] = df.now.split("T");
  const addFrom = M.addsCountFrom(source, rawBoard, etInstant(date, time.slice(0, 5)));
  const dropFrom = addFrom ?? todayDay;
  const dayBoards = rawBoards.map((b) => (b ? { board: b, staged: {} } : null));
  const viewDay = defaultViewDay(source);
  const build = (over: any = {}) =>
    buildWeekGrid({ source, board: rawBoard, staged: {}, dayBoards, incoming: null, dropping: [], viewDay, mode: "espn", held: new Set(), ...over });
  const weekWith = (over: any = {}) => {
    const leaves = over.leave ? [over.leave] : [];
    const bs: any[] = [...withoutDropped(rawBoards, leaves)];
    const dbs = bs.map((b, i) => (b ? { board: b, staged: i === over.day && over.next ? over.next : {} } : null));
    const b0 = (todayDay != null ? bs[todayDay] : undefined) ?? bs.find((b) => !!b) ?? null;
    const st0 = todayDay != null ? dbs[todayDay]?.staged ?? {} : {};
    return build({ board: b0, staged: st0, dayBoards: dbs, dropping: leaves, incoming: over.incoming ?? null }).projected.you;
  };
  const weekNow = weekWith();
  const faGain = (fa: any, replaces: number, from: number | null = null) => {
    const at = from ?? addFrom;
    const player = sourceFromStreamer(fa, source.days, null, at);
    return weekWith({ incoming: at != null ? { player, replaces, from: at } : { player, replaces } }) - weekNow;
  };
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
  return {
    teamId: 1, teamName, demo: df.sample, source, rawBoards, todayDay, addFrom, lineup: { loading: false }, schedulable, pending, pickupDayLabel,
    laneHolders, protectedIds, dropReason, roster, players, faById, streamers, marketReady: true, faGain,
    dropGain: (id: number) => (dropFrom == null ? 0 : weekWith({ leave: { id, from: dropFrom } }) - weekNow),
    lineupGain: (day: number, next: any) => weekWith({ day, next }) - weekNow,
    tz,
  };
}

/** A few writes for a week: mostly the team's own players, now and then one it doesn't have. */
function ops(facts: any, df: any, pool: any[]) {
  const mine = [...new Set<number>((facts.boards ?? []).flatMap((b: any) => (b ? b.players.map((p: any) => p.player_id) : [])))];
  const theirs = (facts.week.days[0]?.opponent_team?.roster ?? []).map((p: any) => p.player_id);
  const someone = () => (chance(0.9) && mine.length ? pick(mine) : theirs.length && chance(0.7) ? pick(theirs) : 990_001);
  const fa = () => (chance(0.92) && pool.length ? pick(pool).player_id : someone());
  const out: any[] = [];
  for (let i = 0; i < 4; i++) out.push({ kind: "swap", a: someone(), b: chance(0.05) ? out.at(-1)?.a ?? someone() : someone() });
  for (let i = 0; i < 4; i++) out.push({ kind: "start", p: someone() });
  for (let i = 0; i < 3; i++) out.push({ kind: "bench", p: someone() });
  for (let i = 0; i < 3; i++) out.push({ kind: "drop", p: someone() });
  for (let i = 0; i < 5; i++) out.push({ kind: "add", fa: fa(), drop: chance(0.4) ? null : someone() });
  return out;
}

/** The plan as the shell reads it: what `planWrite` answered, without the send. */
const answered = (a: any) => ("plan" in a ? { plan: a.plan } : "error" in a ? { error: a.error } : { loading: a.loading });

// The terminal plans on the week under way, never a finished one.
const desks = JSON.parse(await Bun.file(desksArg).text()).filter((c: any) => !c.facts.week.final && !c.desk.finished);
const cases = desks.slice(0, Number(weeksArg ?? Infinity)).map(({ facts, desk: { moves, history, ...desk } }: any) => {
  facts.boards = (facts.boards ?? []).map((b: any, i: number) => (b ? { ...b, roster_version: `v${i}` } : b));
  const n = facts.week.days.length;
  const open = facts.week.days.filter((d: any) => d.day_type !== "past").map((d: any) => d.day_index);
  const pool = desk.free_agents;
  const team = pick(TEAMS);
  // The reader's board for today carries the league's add limits, as ESPN's does.
  const shellFacts = { ...facts, boards: facts.boards.map((b: any, i: number) => (b && i === facts.today_day ? { ...b, acquisitions: desk.adds } : b)) };
  const asks = ops(facts, desk, pool).flatMap((op) =>
    [null, int(0, n - 1), open.length ? pick(open) : null].map((day) => {
      const tz = pick(ZONES);
      const x = shellOf(shellFacts, desk, pool, tz, team);
      const answer = answered(planWrite(x, () => x, op, day));
      return { ask: { team, day, op, tz }, answer };
    })
  );
  return { facts, desk, pool, asks };
});
await Bun.write(outArg ?? "/tmp/plans.json", JSON.stringify(cases));
const all = cases.flatMap((c: any) => c.asks);
const planned = all.filter((a: any) => "plan" in a.answer);
const kinds = Object.fromEntries(["lineup", "add", "drop"].map((k) => [k, planned.filter((a: any) => a.answer.plan.kind === k).length]));
console.log(`wrote ${cases.length} weeks, ${all.length} asks (${planned.length} planned: ${JSON.stringify(kinds)})`);
