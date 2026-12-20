"""
Parity fixtures for the stats rankings' category scores (step 5c): made-up pools of stat lines
run through the backend's Python, written with the request the backend sends the features service
for the same pool, so the Rust tests (`tests/stats.rs`) can check the port against the Python.

FROZEN since step 5d, which deleted the Python this runs (the scorer, the value and the matchup
weighting's caller). Backend commit fa0fdd3 is the last that has it, so this script runs only
against a checkout of that commit, and makes the same cases again:

    git -C ../../backend worktree add /tmp/backend-fa0fdd3 fa0fdd3
    BACKEND=/tmp/backend-fa0fdd3 python tests/fixtures/gen_stats.py        # from features/fantasy/

The fixtures in the repository pin those answers as the Python gave them. What follows describes
the script as it ran.

- The scores: `services.scoring.category_rank.compute_category_scores` (each row's display values,
  z-scores and score, best first) and `category_value.category_values` (the value they make).
- The matchup weighting: `services.ai.fantasy._weigh_matchup` (the weights of
  `services.stream_value` over the pool's spreads, and each player's value weighed by them).
- The request: `services.category_scores_engine.request_of`.

Run from the backend's virtualenv, with the backend checkout on the path:

    BACKEND=../../backend python tests/fixtures/gen_stats.py                # from features/fantasy/

Nothing reaches a database: the pools are made up here (players named by number). A fixture holds
`cases`: each a `name`, the `request` the backend posts and `expected` (the Python's rows in rank
order, and with a matchup its weights).
"""

from __future__ import annotations

import gzip
import json
import os
import random
import sys
from pathlib import Path

BACKEND = Path(os.environ.get("BACKEND", Path(__file__).resolve().parents[4] / "backend")).resolve()
sys.path.insert(0, str(BACKEND))
for _key, _value in (("DATABASE_URL", "postgresql://parity@localhost/parity"), ("CLERK_JWKS_URL", "https://x.invalid"),
                     ("CLERK_SECRET_KEY", "sk_parity"), ("PIPELINE_API_TOKEN", "parity")):
    os.environ.setdefault(_key, _value)

from services import category_scores_engine as engine  # noqa: E402
from services.ai.fantasy import _weigh_matchup  # noqa: E402
from services.scoring.category_rank import PoolRow, compute_category_scores  # noqa: E402
from services.scoring.category_value import category_values  # noqa: E402
from services.scoring.models import CategoryDef, StatLine  # noqa: E402
from services.scoring.vocab import DEFAULT_CATEGORIES  # noqa: E402

OUT = Path(__file__).resolve().parent
NINE = list(DEFAULT_CATEGORIES)
COUNTING = ["pts", "reb", "ast", "stl", "blk", "fg3m", "tov"]


def cats(keys, **flipped) -> list[CategoryDef]:
    """Categories by key, the vocabulary's own direction unless `flipped` says otherwise."""
    return [CategoryDef.for_key(k, flipped.get(k)) for k in keys]


def player(rng: random.Random, pid: int, *, totals: bool) -> PoolRow:
    """One made-up player: a line per game as a rolling window stores it (to one decimal), or as
    a season's totals over his games come out (every decimal a division leaves)."""
    role = rng.choice(["star", "starter", "starter", "bench", "bench", "bench", "deep"])
    scale = {"star": 1.0, "starter": 0.62, "bench": 0.34, "deep": 0.12}[role]
    big = rng.random() < 0.35
    gp = rng.randint(1, 30)
    fga = max(0.0, rng.gauss(17.0, 3.0) * scale)
    fg_pct = min(0.75, max(0.25, rng.gauss(0.52 if big else 0.45, 0.05)))
    fg3a = 0.0 if (big and rng.random() < 0.5) else min(fga, max(0.0, rng.gauss(6.0, 2.5) * scale))
    fg3_pct = min(0.55, max(0.15, rng.gauss(0.36, 0.05)))
    fta = max(0.0, rng.gauss(5.0, 2.5) * scale)
    ft_pct = min(0.95, max(0.4, rng.gauss(0.68 if big else 0.8, 0.08)))
    # a deep-bench player who never gets to the line, or never shoots a three
    if role == "deep" and rng.random() < 0.4:
        fta = 0.0
    fgm, fg3m, ftm = fga * fg_pct, fg3a * fg3_pct, fta * ft_pct
    per_game = {
        "pts": 2 * fgm + fg3m + ftm,
        "reb": max(0.0, rng.gauss(9.5 if big else 4.5, 2.0) * scale),
        "ast": max(0.0, rng.gauss(2.5 if big else 6.0, 2.0) * scale),
        "stl": max(0.0, rng.gauss(1.1, 0.4) * scale),
        "blk": max(0.0, rng.gauss(1.5 if big else 0.4, 0.5) * scale),
        "tov": max(0.0, rng.gauss(2.6, 0.8) * scale),
        "fgm": fgm, "fga": fga, "fg3m": fg3m, "fg3a": fg3a, "ftm": ftm, "fta": fta,
        "min": 34.0 * scale,
    }
    if totals:
        # whole-number totals over his games, as a season row holds them
        line = StatLine.from_dict({k: round(v * gp) for k, v in per_game.items()}).scaled(1 / gp)
        line.gp = 1.0
    else:
        line = StatLine.from_dict({k: round(v, 1) for k, v in per_game.items()})
        line.gp = 1.0
    fpts = round(line.pts + 1.2 * line.reb + 1.5 * line.ast + 3 * line.stl + 3 * line.blk - line.tov, 2)
    return PoolRow(id=pid, name=f"Player {pid}", team=f"T{pid % 30:02d}", gp=gp, line=line,
                   fpts_avg=fpts, fpts_total=round(fpts * gp, 1), espn_id=100_000 + pid)


def pool_of(seed: int, n: int, *, totals: bool) -> list[PoolRow]:
    rng = random.Random(seed)
    return [player(rng, pid, totals=totals) for pid in range(1, n + 1)]


def expected(pool: list[PoolRow], cat_defs: list[CategoryDef], matchup=None) -> dict:
    scored = compute_category_scores(list(pool), list(cat_defs))
    values = category_values(list(pool), list(cat_defs))
    weighed = _weigh_matchup(pool, cat_defs, *matchup) if matchup is not None else None
    rows = []
    for s in scored:
        value, score = values[s.row.id]
        assert score == s.score
        rows.append({"id": s.row.id, "values": s.values, "z": s.z, "score": s.score, "value": value,
                     "matchup_value": weighed.values[s.row.id] if weighed is not None else None})
    return {"rows": rows, "weights": weighed.weights if weighed is not None else None}


def case(name: str, pool: list[PoolRow], cat_defs: list[CategoryDef], matchup=None) -> dict:
    totals = games = None
    if matchup is not None:
        margins, games = matchup
        totals = {key: (you, opp) for key, (you, opp, _better) in margins.items()}
    request = engine.request_of(pool, cat_defs, totals=totals, games=games)
    json.dumps(request, allow_nan=False)
    return {"name": name, "request": request, "expected": expected(pool, cat_defs, matchup)}


def margins_for(rng: random.Random, cat_defs: list[CategoryDef], closeness: float) -> dict:
    """A matchup's projected totals per category: `closeness` 0 is a dead heat everywhere."""
    out = {}
    for c in cat_defs:
        you = round(rng.uniform(20, 600), 1)
        out[c.key] = (you, round(you + rng.gauss(0, closeness * 40), 1), c.higher_is_better)
    return out


def scores_cases() -> list[dict]:
    rolling, season = pool_of(11, 520, totals=False), pool_of(12, 480, totals=True)
    small = pool_of(13, 14, totals=True)
    out = [
        case("nine categories over a rolling window", rolling, cats(NINE)),
        case("nine categories over a season's per-game lines", season, cats(NINE)),
        case("counting categories only", rolling, cats(["pts", "reb", "ast", "stl", "blk", "fg3m"])),
        case("the rates alone", season, cats(["fg_pct", "ft_pct", "fg3_pct"])),
        case("one category", rolling, cats(["blk"])),
        case("turnovers counted as good, points as bad", small, cats(["tov", "pts", "ast"], tov=True, pts=False)),
        case("every makes-and-attempts stat as a count", season,
             cats(["fgm", "fga", "ftm", "fta", "fg3m", "fg3a", "pts", "tov"])),
        case("no categories at all", small, []),
        case("an empty pool", [], cats(NINE)),
        case("a pool of one", small[:1], cats(NINE)),
        case("a pool of two", small[:2], cats(NINE)),
    ]
    # a category nobody differs in, and one nobody attempts: both score everyone 0
    flat = pool_of(14, 40, totals=False)
    for row in flat:
        row.line.blk = 0.7
        row.line.fta = row.line.ftm = 0.0
    out.append(case("a category with no spread and a rate nobody attempts", flat, cats(NINE)))
    # equal scores: twins in everything but fantasy points, and twins in that too
    twins = pool_of(15, 12, totals=True)
    twins[3].line, twins[7].line, twins[9].line = twins[1].line, twins[1].line, twins[1].line
    twins[3].fpts_avg, twins[7].fpts_avg, twins[9].fpts_avg = twins[1].fpts_avg + 1.0, twins[1].fpts_avg, 0.0
    out.append(case("equal scores keep the tiebreak, then the order sent", twins, cats(NINE)))
    return out


def matchup_cases() -> list[dict]:
    rng = random.Random(21)
    rolling, small = pool_of(22, 505, totals=False), pool_of(23, 9, totals=True)
    six = cats(["pts", "reb", "ast", "stl", "blk", "fg3m"])
    seven = cats(COUNTING)
    out = [
        case("six counting categories, a mixed week", rolling, six, (margins_for(rng, six, 1.0), 3.4)),
        case("turnovers among them", rolling, seven, (margins_for(rng, seven, 0.5), 2.0)),
        case("a dead heat everywhere", rolling, six, (margins_for(rng, six, 0.0), 1.2)),
        case("every category long decided", rolling, six, (margins_for(rng, six, 60.0), 0.4)),
        case("no games left to play", rolling, six, (margins_for(rng, six, 1.0), 0.0)),
        case("a small pool", small, seven, (margins_for(rng, seven, 1.0), 5 / 30)),
        case("a pool of one has no spread", small[:1], six, (margins_for(rng, six, 1.0), 2.0)),
        case("one category in the read", rolling, cats(["blk"]), (margins_for(rng, cats(["blk"]), 0.2), 3.0)),
    ]
    return out


def write(name: str, cases: list[dict]) -> None:
    path = OUT / f"{name}.json.gz"
    with gzip.open(path, "wt", encoding="utf-8") as f:
        json.dump({"cases": cases}, f, separators=(",", ":"), allow_nan=False)
    rows = sum(len(c["expected"]["rows"]) for c in cases)
    print(f"{path.name}: {len(cases)} cases, {rows} rows, {path.stat().st_size // 1024} KB")


if __name__ == "__main__":
    write("stats_scores", scores_cases())
    write("stats_matchup", matchup_cases())
