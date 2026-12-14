"""Generate the matchup what-if's parity fixture from the backend's own code.

Run from fantasy/ with the backend's venv:

    BACKEND=/path/to/backend /path/to/backend/.venv/bin/python tests/fixtures/gen_matchup.py

Made-up points matchups (seeded): both rosters with our stored averages and their game days left
from the backend's calendar, the players Dime adds, and a few moves in any order, some of which the
backend refuses (a drop of a player not on the roster then, an add of one already on it). Each case
holds two expectations:

- `stored`: without the engine, the backend's own `matchup_projection.apply_moves`, `games_counted`
  and `points_projection` (your side before and after the moves, the opponent's as it stands) and
  `matchup_odds.points_chance`, or "invalid" where `apply_moves` raises;
- `engine`: with the case's engine (six teams' nights, which now and then differ from the backend's
  calendar, and a value and chance per night for the players it prices), each player whose every
  game day it prices counts those nights' expected points (value times chance, to 2 decimals), the
  rest their stored average per game. The games each player counts for are `apply_moves`' own; the
  days behind them are written out here and checked against its counts.

Writes matchup_whatifs.json.gz: the request the backend sends, the engine's side as the test's
source reads it, and both expectations.
"""

import gzip
import json
import os
import random
import sys
from datetime import date, timedelta
from pathlib import Path

BACKEND = Path(os.environ.get("BACKEND", Path(__file__).resolve().parents[4] / "backend")).resolve()
sys.path.insert(0, str(BACKEND))
for _key, _value in (("DATABASE_URL", "postgresql://parity@localhost/parity"), ("CLERK_JWKS_URL", "https://x.invalid"),
                     ("CLERK_SECRET_KEY", "sk_parity"), ("PIPELINE_API_TOKEN", "parity")):
    os.environ.setdefault(_key, _value)

from services.matchup_odds import points_chance  # noqa: E402
from services.matchup_projection import (  # noqa: E402
    Move, MoveInvalid, SidePlayer, apply_moves, games_counted, points_projection,
)

OUT = Path(__file__).parent
TEAMS = ["SAS", "OKC", "LAL", "BOS", "DEN", "NYK", "MIA", "PHX"]
REACH_DAYS = 21
CASES = 800


def r2(x):
    return round(x, 2)


def value(rng: random.Random) -> float:
    roll = rng.random()
    if roll < 0.05:
        return 0.0
    if roll < 0.10:
        return r2(rng.uniform(-2, 3))          # a points league with harsh turnovers
    return r2(rng.uniform(4, 62))


def case(rng: random.Random, n: int) -> dict:
    start = date(2026, 12, 14) + timedelta(days=7 * rng.randint(0, 10))
    last_day = 13 if rng.random() < 0.15 else 6
    today_index = rng.randint(0, last_day)
    today = start + timedelta(days=today_index)
    # the backend's calendar: each team's game days in the matchup
    calendar = {t: sorted(rng.sample(range(last_day + 1), rng.randint(1, min(last_day + 1, 4 * (last_day + 1) // 7))))
                for t in TEAMS}
    # the engine's nights: the calendar's, now and then one moved or added
    nights = {}
    for t, days in calendar.items():
        dates = {start + timedelta(days=d) for d in days}
        if rng.random() < 0.15:
            dates.add(start + timedelta(days=rng.randint(0, last_day)))
        if rng.random() < 0.1 and len(dates) > 1:
            dates.discard(sorted(dates)[rng.randrange(len(dates))])
        # and the rest of the season, so a night after the matchup's end exists too
        dates |= {start + timedelta(days=last_day + k) for k in (2, 4, 6)}
        nights[t] = sorted(dates)

    ids = iter(rng.sample(range(1_000, 9_999), 80))

    def player(team=None, counts=None, nba=True) -> tuple[SidePlayer, dict]:
        team = team or rng.choice(TEAMS)
        pid = next(ids) if nba else None
        days = tuple(d for d in calendar[team] if d >= today_index)
        if rng.random() < 0.05:
            team = rng.choice(TEAMS)           # traded: the provider's team, the calendar's days of the old one
        sp = SidePlayer(pid, f"P{pid}", team, value(rng), days, counts if counts is not None else rng.random() < 0.85)
        return sp, {"player_id": pid, "name": sp.name, "value": sp.value, "game_days": list(days), "counts": sp.counts}

    you = [player(nba=rng.random() > 0.04) for _ in range(rng.randint(8, 15))]
    opp = [player(nba=rng.random() > 0.04) for _ in range(rng.randint(8, 15))]
    adds = [player(counts=True) for _ in range(rng.randint(0, 4))]
    by_id = {sp.player_id: sp for sp, _ in adds}

    # the moves: adds with or without a drop, pure drops, re-adds; now and then a bad one
    held = [sp.player_id for sp, _ in you if sp.player_id is not None]
    moves, wire = [], []
    for sp, _ in adds:
        day = rng.randint(today_index, last_day)
        drop = rng.choice(held) if held and rng.random() < 0.7 else None
        if drop is not None and rng.random() > 0.05:
            held.remove(drop)
        moves.append(Move(day, sp, drop))
        wire.append({"day": day, "add": sp.player_id, "drop": drop})
    if held and rng.random() < 0.3:
        drop = rng.choice(held)
        day = rng.randint(today_index, last_day)
        moves.append(Move(day, None, drop))
        wire.append({"day": day, "add": None, "drop": drop})
    if adds and rng.random() < 0.15:
        sp = adds[0][0]                        # dropped again later, or added twice (refused)
        day = rng.randint(today_index, last_day)
        if rng.random() < 0.5:
            moves.append(Move(day, None, sp.player_id))
            wire.append({"day": day, "add": None, "drop": sp.player_id})
        else:
            moves.append(Move(day, sp, None))
            wire.append({"day": day, "add": sp.player_id, "drop": None})
    order = list(range(len(moves)))
    rng.shuffle(order)
    moves, wire = [moves[i] for i in order], [wire[i] for i in order]

    current = (r2(rng.uniform(0, 900)) if today_index else 0.0, r2(rng.uniform(0, 900)) if today_index else 0.0)
    roster, opponent = [sp for sp, _ in you], [sp for sp, _ in opp]

    # the engine: a value and chance per night for most NBA ids, on their provider team's nights
    priced = {}
    for sp in [*roster, *opponent, *[a for a, _ in adds]]:
        if sp.player_id is None or rng.random() < 0.12:
            continue
        team = sp.team if rng.random() > 0.03 else rng.choice(TEAMS)
        priced[sp.player_id] = {
            "team": team, "value": r2(rng.uniform(0, 60)),
            "chance": {d.isoformat(): rng.choice([1.0, 1.0, 1.0, 0.9, 0.75, 0.5, 0.25, 0.0]) for d in nights[team]},
        }

    def game_prices(sp: SidePlayer):
        """Each game day's expected points, or None unless the engine prices every one."""
        p = priced.get(sp.player_id)
        if p is None or not sp.game_days:
            return None
        out = []
        for d in sp.game_days:
            day = start + timedelta(days=d)
            if day < today or day > today + timedelta(days=REACH_DAYS) or day not in nights[p["team"]]:
                return None
            out.append(r2(p["value"] * p["chance"].get(day.isoformat(), 0.0)))
        return out

    stored = engine = None
    try:
        what_if = apply_moves(roster, moves, last_day=last_day)
    except MoveInvalid:
        stored = engine = "invalid"
    if stored is None:
        before_counted = games_counted(roster, last_day=last_day)
        before = points_projection(current[0], before_counted)
        after = points_projection(current[0], what_if.counted)
        opponent_projected = points_projection(current[1], games_counted(opponent, last_day=last_day))
        stored = {
            "you": {"before": before, "after": after}, "opponent": opponent_projected,
            "win_chance": {"before": points_chance(current[0], current[1], before, opponent_projected),
                           "after": points_chance(current[0], current[1], after, opponent_projected)},
            "moves": [{"day": a.day, "add": a.add.player_id if a.add else None, "add_games": a.add_games,
                       "drop": a.drop.player_id if a.drop else None, "drop_games": a.drop_games}
                      for a in what_if.moves],
        }

        # the engine's figures: the same holdings, the days behind each one's games written out
        prices = {id(sp): game_prices(sp) for sp in [*roster, *opponent, *by_id.values()]}

        def points(sp, days):
            n = prices[id(sp)]
            if n is None:
                return sp.value * len(days)
            return sum(n[sp.game_days.index(d)] for d in days)

        holdings = [[sp, None, None] for sp in roster]
        applied = []
        for m in sorted(moves, key=lambda m: m.day):
            drop_pts = add_pts = 0.0
            if m.drop_id is not None:
                h = next(h for h in holdings if h[2] is None and h[0].player_id == m.drop_id)
                h[2] = m.day
                if h[0].counts:
                    drop_pts = r2(points(h[0], [d for d in h[0].game_days if m.day <= d <= last_day]))
            if m.add is not None:
                holdings.append([m.add, m.day, None])
                if m.add.counts:
                    add_pts = r2(points(m.add, [d for d in m.add.game_days if m.day <= d <= last_day]))
            applied.append((add_pts, drop_pts))
        merged = {}
        for sp, s, e in holdings:
            days = [d for d in sp.game_days if d <= last_day and (s is None or d >= s) and (e is None or d < e)]
            merged.setdefault(id(sp), [sp, []])[1].extend(days)
        assert [len(days) for _, days in merged.values()] == [g for _, g in what_if.counted]

        def side(current_score, entries):
            return r2(current_score + sum(points(sp, days) for sp, days in entries if sp.counts))

        e_before = side(current[0], [(sp, [d for d in sp.game_days if d <= last_day]) for sp in roster])
        e_after = side(current[0], list(merged.values()))
        e_opp = side(current[1], [(sp, [d for d in sp.game_days if d <= last_day]) for sp in opponent])
        engine = {
            "you": {"before": e_before, "after": e_after}, "opponent": e_opp,
            "win_chance": {"before": points_chance(current[0], current[1], e_before, e_opp),
                           "after": points_chance(current[0], current[1], e_after, e_opp)},
            "moves": [dict(row, add_points=a, drop_points=d) for row, (a, d) in zip(stored["moves"], applied)],
            "priced": sum(1 for v in prices.values() if v is not None),
        }

    request = {
        "start": start.isoformat(), "today": today.isoformat(), "last_day": last_day,
        "weights": {"pts": 1.0, "reb": 1.2, "ast": 1.5, "stl": 3.0, "blk": 3.0, "tov": -1.0},
        "current": list(current),
        "you": [w for _, w in you], "opponent": [w for _, w in opp], "adds": [w for _, w in adds],
        "moves": wire,
    }
    source = {
        "known_from": today.isoformat(),
        "nights": {t: [d.isoformat() for d in ds] for t, ds in nights.items()},
        "players": {str(k): v for k, v in priced.items()},
    }
    return {"n": n, "request": request, "source": source, "stored": stored, "engine": engine}


def main() -> None:
    rng = random.Random(20261213)
    cases = [case(rng, n) for n in range(CASES)]
    with gzip.open(OUT / "matchup_whatifs.json.gz", "wt") as f:
        json.dump(cases, f, separators=(",", ":"))
    invalid = sum(1 for c in cases if c["stored"] == "invalid")
    moves = sum(len(c["stored"]["moves"]) for c in cases if c["stored"] != "invalid")
    priced = sum(c["engine"]["priced"] for c in cases if c["engine"] != "invalid")
    print(f"{len(cases)} cases, {invalid} refused, {moves} moves applied, {priced} players priced by the engine")


if __name__ == "__main__":
    main()
