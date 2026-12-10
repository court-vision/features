"""
Parity fixtures for the fantasy crate and the optimizer's league routes: synthetic leagues run
through the backend's Python (`services.league_projection.project`, `league_values.price_league`,
`league_moves.move_test`, and for step 2b `league_moves.find_trades` and the streaming line's
`optimizer_client.line_request` and `streaming_line.matchup_line`), written with the league
request and the per-night prices the Rust side reads, so `tests/parity.rs` here and
`optimizer/tests/league_parity.rs` can check the ports against the Python within a tolerance.

Run from the backend's virtualenv, with the backend checkout on the path:

    BACKEND=../../backend python tests/fixtures/gen_parity.py   # from features/fantasy/

Each player's value per game is constant and his chance per game follows a timeline of runs, as
the Python prices a snapshot; the Rust side gets the same numbers night by night. The leagues are
made up (teams T00..T29, players named by number), never real players.
"""

from __future__ import annotations

import dataclasses
import gzip
import json
import os
import random
import sys
from datetime import date, timedelta
from pathlib import Path

# the backend checkout beside features/ unless BACKEND names another
BACKEND = Path(os.environ.get("BACKEND", Path(__file__).resolve().parents[4] / "backend")).resolve()
sys.path.insert(0, str(BACKEND))
# the backend's settings want these to import; nothing here reaches a database or a service
for _key, _value in (("DATABASE_URL", "postgresql://parity@localhost/parity"), ("CLERK_JWKS_URL", "https://x.invalid"),
                     ("CLERK_SECRET_KEY", "sk_parity"), ("PIPELINE_API_TOKEN", "parity")):
    os.environ.setdefault(_key, _value)

from services import league_moves as lm  # noqa: E402
from services import league_projection as lp  # noqa: E402
from services import league_values as lv  # noqa: E402
from services import optimizer_client as oc  # noqa: E402
from services import streaming_line as sl  # noqa: E402
from services.live_projection import Run, chance_on  # noqa: E402

OUT = Path(__file__).resolve().parent
RUNS = 10_000
NBA = [f"T{i:02d}" for i in range(30)]
SLOTS = {"PG": 1, "SG": 1, "SF": 1, "PF": 1, "C": 1, "G": 1, "F": 1, "UT": 3, "BE": 3, "IR": 1}
# ESPN's lineup slot ids, as the streaming line names slots
SLOT_IDS = {"PG": 0, "SG": 1, "SF": 2, "PF": 3, "C": 4, "G": 5, "F": 6, "UT": 11}
POS_SLOTS = {"PG": ("PG", "G"), "SG": ("SG", "G"), "SF": ("SF", "F"), "PF": ("PF", "F"), "C": ("C",)}


def eligible(rnd: random.Random) -> list[str]:
    positions = rnd.sample(list(POS_SLOTS), rnd.choice([1, 1, 2]))
    out = {"UT", "BE", "IR"}
    for p in positions:
        out.update(POS_SLOTS[p])
    return sorted(out)


def case(seed: int, *, playoff_teams: int, teams: int, in_playoffs: bool = False) -> dict:
    rnd = random.Random(seed)
    start = date(2026, 10, 19)
    # calendar weeks 1..24, week 17 two weeks long (an All-Star week)
    spans, at = [], start
    for n in range(1, 25):
        length = 14 if n == 17 else 7
        spans.append((n, at, length))
        at += timedelta(days=length)
    last = at - timedelta(days=1)
    # the NBA's games: most days a dozen or so teams, a quiet day now and then, and week 8 with
    # four days nobody has scheduled yet (a Cup window)
    nights: dict[str, list[date]] = {t: [] for t in NBA}
    day = start
    while day <= last:
        week8 = spans[7][1] <= day < spans[7][1] + timedelta(days=4)
        k = 0 if week8 or rnd.random() < 0.05 else rnd.choice([4, 6, 8, 10, 12, 14, 16, 18])
        for t in rnd.sample(NBA, k):
            nights[t].append(day)
        day += timedelta(days=1)

    regular = 18
    periods = {m: [m] for m in range(1, regular + 1)}
    periods.update({19: [19, 20], 20: [21, 22], 21: [23, 24]})
    current = 20 if in_playoffs else 10
    week_of = {n: (s, ln) for n, s, ln in spans}
    today = week_of[periods[current][0]][0] + timedelta(days=2)

    pid = iter(range(1000, 100000))

    def player(name: str, slot: str | None) -> tuple[dict, lp.ProjPlayer, dict | None]:
        team = rnd.choice(NBA)
        value = round(rnd.uniform(8, 55), 2)
        slots = eligible(rnd)
        nba, espn = next(pid), None
        espn = nba + 50000
        kind = rnd.random()
        if kind < 0.08:
            # off the stored-stats fallback: out, or hasn't played, or a full chance
            chance = 0.0 if rnd.random() < 0.4 else 1.0
            unplayed = chance == 0.0 and rnd.random() < 0.5
            proj = lp.ProjPlayer(name=name, team=team, value=value, slots=frozenset(slots), chance=chance,
                                 player_id=None, projected=False, slot=slot, unplayed=unplayed, espn_id=espn)
            req = {"name": name, "espn_id": espn, "player_id": None, "team": team, "slots": slots, "slot": slot,
                   "fallback": {"value": value, "chance": chance, "unplayed": unplayed}}
            return req, proj, None
        if kind < 0.18:
            back = today + timedelta(days=rnd.randint(1, 40))
            timeline = (Run(first=today, last=back - timedelta(days=1), games=3, chance=0.0),
                        Run(first=back, last=last, games=40, chance=round(rnd.uniform(0.7, 1.0), 3)))
        elif kind < 0.25:
            timeline = (Run(first=today, last=last, games=60, chance=0.0),)
        else:
            timeline = (Run(first=today, last=last, games=60, chance=round(rnd.uniform(0.75, 1.0), 3)),)
        proj = lp.ProjPlayer(name=name, team=team, value=value, slots=frozenset(slots), timeline=timeline,
                             player_id=nba, projected=True, slot=slot, espn_id=espn)
        req = {"name": name, "espn_id": espn, "player_id": nba, "team": team, "slots": slots, "slot": slot}
        source = {"team": team, "value": value,
                  "chance": {d.isoformat(): chance_on(timeline, d) for d in nights[team] if d >= today}}
        return req, proj, (nba, source)

    rosters_req, rosters_py, players_src = [], [], {}
    for t in range(1, teams + 1):
        layout = ["PG", "SG", "SF", "PF", "C", "G", "F", "UT", "UT", "UT", "BE", "BE", "BE"]
        if rnd.random() < 0.6:
            layout.append("IR")
        rq, py = [], []
        for i, slot in enumerate(layout):
            r, p, s = player(f"Player {t}-{i}", slot)
            rq.append(r)
            py.append(p)
            if s:
                players_src[s[0]] = s[1]
        rosters_req.append({"league_team_id": t, "team_name": f"Team {t}", "players": rq})
        rosters_py.append(lp.Roster(league_team_id=t, team_name=f"Team {t}", players=tuple(py)))
    fa_req, fa_py = [], []
    for i in range(40):
        r, p, s = player(f"Free {i}", None)
        fa_req.append(r)
        fa_py.append(p)
        if s:
            players_src[s[0]] = s[1]

    ids = list(range(1, teams + 1))
    schedule, standings = [], {t: {"w": 0, "l": 0, "t": 0, "pf": 0.0, "pa": 0.0} for t in ids}
    for m in range(1, regular + 1):
        order = ids[:]
        rnd.shuffle(order)
        pairs = [(order[i], order[i + 1] if i + 1 < len(order) else None) for i in range(0, len(order), 2)]
        for h, a in pairs:
            p = {"matchup": m, "home": h, "away": a, "home_score": None, "away_score": None, "winner": None}
            if m < current:
                hs, as_ = round(rnd.uniform(900, 1400), 1), round(rnd.uniform(900, 1400), 1)
                p.update(home_score=hs, away_score=as_ if a else None)
                if a:
                    p["winner"] = "home" if hs > as_ else ("away" if as_ > hs else "tie")
                    for x, y, sx, sy in ((h, a, hs, as_), (a, h, as_, hs)):
                        standings[x]["w" if sx > sy else ("l" if sx < sy else "t")] += 1
                        standings[x]["pf"] += sx
                        standings[x]["pa"] += sy
            elif m == current:
                p.update(home_score=round(rnd.uniform(200, 600), 1), away_score=round(rnd.uniform(200, 600), 1) if a else None)
            schedule.append(p)
    ranked = sorted(ids, key=lambda t: (-standings[t]["w"], -standings[t]["pf"]))
    standings_req = [{"league_team_id": t, "team_name": f"Team {t}", "rank": ranked.index(t) + 1,
                      "wins": standings[t]["w"], "losses": standings[t]["l"], "ties": standings[t]["t"],
                      "points_for": round(standings[t]["pf"], 1), "points_against": round(standings[t]["pa"], 1)}
                     for t in ids]
    playing_today = [t for t in NBA if today in nights[t]]
    left = {t: rnd.choice([0.0, 0.35, 1.0]) for t in rnd.sample(playing_today, min(3, len(playing_today)))}
    reseed = rnd.random() < 0.5
    seed_runs = rnd.randrange(2**31)

    league = lp.League(
        rosters=tuple(rosters_py),
        standings=tuple(lp.Standing(league_team_id=s["league_team_id"], team_name=s["team_name"], rank=s["rank"],
                                    wins=s["wins"], losses=s["losses"], ties=s["ties"], points_for=s["points_for"],
                                    points_against=s["points_against"]) for s in standings_req),
        schedule=tuple(lp.Pairing(**p) for p in schedule),
        periods=periods, current_matchup=current, regular_season_matchups=regular, playoff_teams=playoff_teams,
        roster_slots=SLOTS, mine=1, reseed=reseed, today_left=left,
    )
    weeks = [lp.DatedWeek(number=n, start=s, days=tuple(
        frozenset(t for t in NBA if (s + timedelta(days=i)) in set(nights[t])) for i in range(ln)))
        for n, s, ln in spans]

    request = {
        "today": today.isoformat(), "weights": {"pts": 1.0},
        "weeks": [{"number": n, "start": s.isoformat(), "days": ln} for n, s, ln in spans],
        "periods": {str(k): v for k, v in periods.items()}, "current_matchup": current,
        "regular_season_matchups": regular, "playoff_teams": playoff_teams, "reseed": reseed, "mine": 1,
        "roster_slots": SLOTS, "today_left": left, "standings": standings_req, "schedule": schedule,
        "rosters": rosters_req, "free_agents": fa_req, "seed": seed_runs, "runs": RUNS,
    }
    source = {"known_from": start.isoformat(),
              "nights": {t: [d.isoformat() for d in ds] for t, ds in nights.items()},
              "players": {str(k): v for k, v in players_src.items()}}

    projection = lp.project(league, weeks, today, runs=RUNS, seed=seed_runs)
    final = lv.final_matchup(regular, playoff_teams, teams)
    values = {}
    for key, first, last_m in (("this_week", None, None), ("next_4", None, None), ("rest_of_season", None, None),
                               ("playoffs", None, None), (None, current + 1, current + 2)):
        try:
            lo, hi = lv.window_range(key, first, last_m, current=current, regular=regular, final=final)
        except lv.WindowError as e:
            values[str(key)] = {"window": {"key": key, "first": first, "last": last_m}, "error": e.code}
            continue
        res = lv.price_league(league, fa_py, weeks, today, lo, hi, key)
        res["rostered"] = [[dataclasses.asdict(x) for x in res["rostered"][r.league_team_id]] for r in rosters_py]
        res["free_agents"] = [dataclasses.asdict(x) for x in res["free_agents"]]
        values[str(key)] = {"window": {"key": key, "first": lo, "last": hi}, "result": res}

    def mine_ids(slot_filter=None):
        return [p.espn_id for p in rosters_py[0].players if slot_filter is None or slot_filter(p)]

    partner = rosters_py[2]
    fa_free = [p.espn_id for p in fa_py]
    moves = [
        {"give": [rosters_py[0].players[0].espn_id], "get": [partner.players[1].espn_id], "partner": 3},
        {"add": [fa_free[0]], "drop": [rosters_py[0].players[12].espn_id]},
        {"give": [rosters_py[0].players[2].espn_id, rosters_py[0].players[3].espn_id],
         "get": [partner.players[4].espn_id], "partner": 3},
        {"give": [rosters_py[0].players[5].espn_id], "get": [partner.players[6].espn_id, partner.players[7].espn_id],
         "partner": 3},
        {"add": [fa_free[1]]},
        {"drop": [rosters_py[0].players[11].espn_id], "from_day": (today + timedelta(days=3)).isoformat()},
        {"give": [rosters_py[0].players[0].espn_id], "get": [partner.players[1].espn_id], "partner": 1},
    ]
    move_results = []
    for mv in moves:
        move = lm.Move(give=tuple(mv.get("give", ())), get=tuple(mv.get("get", ())), add=tuple(mv.get("add", ())),
                       drop=tuple(mv.get("drop", ())), partner=mv.get("partner"))
        from_day = date.fromisoformat(mv["from_day"]) if mv.get("from_day") else None
        try:
            res = lm.move_test(league, weeks, today, fa_py, move, runs=RUNS, seed=seed_runs, from_day=from_day)
            move_results.append({"move": mv, "result": res})
        except lm.MoveError as e:
            move_results.append({"move": mv, "error": e.code})

    # the trade finder over a few windows, as the Team desk asks for it
    trade_cases = [
        {"window": {"first": current, "last": final},
         "search": {"protected": [rosters_py[0].players[0].espn_id], "partner": None, "from_day": None}},
        {"window": {"first": current, "last": min(current + 1, final)},
         "search": {"protected": [], "partner": 3, "from_day": None}},
        {"window": {"first": min(current + 1, final), "last": min(current + 3, final)},
         "search": {"protected": [rosters_py[0].players[4].espn_id], "partner": None,
                    "from_day": (today + timedelta(days=3)).isoformat()}},
    ]
    trades = []
    for tc in trade_cases:
        w, sr = tc["window"], tc["search"]
        from_day = date.fromisoformat(sr["from_day"]) if sr["from_day"] else None
        res = lm.find_trades(league, weeks, today, fa_py, w["first"], w["last"], protected=frozenset(sr["protected"]),
                             partner=sr["partner"], from_day=from_day)
        trades.append({**tc, "result": res})

    # the streaming line for the current matchup and the next, your roster against every free agent
    def eligible_ids(p: lp.ProjPlayer) -> list[int]:
        return sorted(SLOT_IDS[s] for s in p.slots if s in SLOT_IDS)

    mine_py = rosters_py[0]
    line_players = [sl.LinePlayer(p.espn_id, p, frozenset(eligible_ids(p)), protected=i == 1, on_ir=p.slot == "IR")
                    for i, p in enumerate(mine_py.players)]
    line_free = [sl.LineFreeAgent(f.espn_id, f, frozenset(eligible_ids(f)),
                                  available_on=today + timedelta(days=2) if i % 9 == 4 else None)
                 for i, f in enumerate(fa_py)]
    by_number = {w.number: w for w in weeks}
    line_matchups = []
    for m, adds in ((current, 2), (current + 1, 3)):
        if m > final:
            continue
        days = [(w.start + timedelta(days=i), teams) for n in lp.matchup_weeks(periods, m) if n in by_number
                for w in (by_number[n],) for i, teams in enumerate(w.days)
                if w.start + timedelta(days=i) > today]
        line_matchups.append((days, adds))
    line_slots = {SLOT_IDS[s]: n for s, n in SLOTS.items() if s in SLOT_IDS}
    line_in = {
        "matchups": [{"days": [d.isoformat() for d, _ in days], "adds": adds} for days, adds in line_matchups],
        "slot_counts": [[s, n] for s, n in line_slots.items()],
        "rehold_after": 2,
        "players": [{"espn_id": p.espn_id, "eligible": sorted(p.slots), "protected": p.protected, "on_ir": p.on_ir}
                    for p in line_players],
        "free_agents": [{"espn_id": f.espn_id, "eligible": sorted(f.slots),
                         "available_on": f.available_on.isoformat() if f.available_on else None} for f in line_free],
    }
    line_req = oc.line_request(line_players, line_free, line_matchups, line_slots, rehold_after=2)
    line_answer = [oc.line_to_json(sl.matchup_line(line_players, line_free, days, line_slots, adds, rehold_after=2))
                   for days, adds in line_matchups]
    line = {"line": line_in, "request": line_req, "matchups": line_answer}

    return {"request": request, "source": source, "projection": projection, "values": values, "moves": move_results,
            "trades": trades, "line": line}


def main() -> None:
    cases = {
        "league_a": case(11, playoff_teams=6, teams=10),
        "league_b": case(23, playoff_teams=4, teams=12),
        "league_c": case(37, playoff_teams=8, teams=10),
        "league_playoffs": case(41, playoff_teams=4, teams=8, in_playoffs=True),
    }
    for name, data in cases.items():
        with gzip.open(OUT / f"{name}.json.gz", "wt") as f:
            json.dump(data, f, default=str)
        print(name, len(json.dumps(data, default=str)) // 1024, "KB")


if __name__ == "__main__":
    main()
