"""Generate the move ledger's parity fixtures from the backend's own scoring.

Run from fantasy/ with the backend's venv:

    BACKEND=/path/to/backend /path/to/backend/.venv/bin/python tests/fixtures/gen_ledger.py

Made-up players, games and moves (seeded), scored by `services.move_ledger.score_window`
with `resolve_scoring`, for a points league (fractional weights, double-doubles) and a
9-cat league with A/TO. Writes ledger_points.json.gz and ledger_categories.json.gz: the
request the data platform would send and the windows Python built.
"""

import gzip
import json
import os
import random
import sys
from datetime import date, timedelta
from pathlib import Path
from types import SimpleNamespace

BACKEND = Path(os.environ.get("BACKEND", Path(__file__).resolve().parents[4] / "backend")).resolve()
sys.path.insert(0, str(BACKEND))
for _key, _value in (("DATABASE_URL", "postgresql://parity@localhost/parity"), ("CLERK_JWKS_URL", "https://x.invalid"),
                     ("CLERK_SECRET_KEY", "sk_parity"), ("PIPELINE_API_TOKEN", "parity")):
    os.environ.setdefault(_key, _value)

from services import move_ledger as ml  # noqa: E402
from services.scoring.models import StatLine  # noqa: E402
from services.scoring.resolver import resolve_scoring  # noqa: E402
from services.scoring.vocab import COUNTING_KEYS, STATS  # noqa: E402

OUT = Path(__file__).parent
FIRST = date(2026, 10, 21)
LAST = date(2026, 12, 10)
THROUGH = date(2026, 12, 9)
ROW_KEYS = StatLine.ROW_KEYS


def game_line(rng: random.Random) -> dict[str, float]:
    fga = rng.randint(2, 24)
    fgm = rng.randint(0, fga)
    fg3a = rng.randint(0, min(fga, 12))
    fg3m = rng.randint(0, min(fg3a, fgm))
    fta = rng.randint(0, 12)
    ftm = rng.randint(0, fta)
    return {
        "pts": float(2 * (fgm - fg3m) + 3 * fg3m + ftm), "reb": float(rng.randint(0, 16)),
        "ast": float(rng.randint(0, 13)), "stl": float(rng.randint(0, 4)), "blk": float(rng.randint(0, 5)),
        "tov": float(rng.randint(0, 6)), "fgm": float(fgm), "fga": float(fga), "fg3m": float(fg3m),
        "fg3a": float(fg3a), "ftm": float(ftm), "fta": float(fta), "min": round(rng.uniform(8, 40), 2),
    }


def world(seed: int):
    rng = random.Random(seed)
    players = list(range(1, 41))
    games: dict[int, list[tuple[date, dict]]] = {}
    for p in players:
        day, out = FIRST, []
        while day <= LAST:
            if rng.random() < 0.55:
                out.append((day, game_line(rng)))
            day += timedelta(days=1)
        games[p] = out
    weeks = [(FIRST + timedelta(days=7 * i), FIRST + timedelta(days=7 * i + 6)) for i in range(8)]
    moves = []
    for _ in range(90):
        day = FIRST + timedelta(days=rng.randint(0, (LAST - FIRST).days))
        end = next((e for s, e in weeks if s <= day <= e), None)
        if rng.random() < 0.1:
            end = day - timedelta(days=1)                       # a matchup that ended before: the day alone
        if rng.random() < 0.1:
            end = None
        kind = rng.random()
        add = drop = None
        if kind < 0.75:
            pid = rng.choice(players) if rng.random() > 0.05 else None
            active = sorted({day + timedelta(days=rng.randint(0, 20)) for _ in range(rng.randint(0, 12))})
            add = {"player_id": pid, "active_days": [d.isoformat() for d in active]}
        if kind > 0.4:
            drop = {"player_id": rng.choice(players) if rng.random() > 0.05 else None}
        if add is None and drop is None:
            drop = {"player_id": rng.choice(players)}
        moves.append({"day": day.isoformat(), "matchup_end": end.isoformat() if end else None, "add": add, "drop": drop})
    return games, moves


def scored(games, moves, scoring):
    lines = {p: [(d, StatLine.from_dict(l | {"gp": 1.0}).with_game_flags()) for d, l in g] for p, g in games.items()}
    out = []
    for m in moves:
        day = date.fromisoformat(m["day"])
        end = date.fromisoformat(m["matchup_end"]) if m["matchup_end"] else None
        move = SimpleNamespace(add=(1, "a") if m["add"] is not None else None, drop=(2, "d") if m["drop"] is not None else None)
        active = {date.fromisoformat(d) for d in (m["add"] or {}).get("active_days", [])}
        windows = {
            name: ml.score_window(move, span, THROUGH, add_nba=(m["add"] or {}).get("player_id"),
                                  drop_nba=(m["drop"] or {}).get("player_id"), games=lines,
                                  active_days=active, scoring=scoring)
            for name, span in ml.windows_of(day, end).items()
        }
        out.append(windows)
    return out


def request(games, moves, scoring):
    cats = []
    if scoring.is_categories:
        for c in scoring.categories.categories:
            d = STATS[c.key]
            cats.append({"key": c.key, "higher_is_better": c.higher_is_better,
                         "numerator": d.numerator if c.is_rate else None,
                         "denominator": d.denominator if c.is_rate else None})
    weights = [[k, float(v)] for k, v in scoring.point_weights.items() if k in COUNTING_KEYS and v]
    return {
        "scoring": {"format": scoring.format, "point_weights": weights, "categories": cats},
        "stats_through": THROUGH.isoformat(),
        "games": [{"player_id": p, "date": d.isoformat(), "line": l} for p, g in games.items() for d, l in g],
        "moves": moves,
    }


def write(name, games, moves, scoring):
    body = {"request": request(games, moves, scoring), "expected": scored(games, moves, scoring)}
    with gzip.open(OUT / f"{name}.json.gz", "wt") as f:
        json.dump(body, f, separators=(",", ":"))
    print(name, len(moves), "moves")


points_league = SimpleNamespace(
    scoring_type="points", categories=None, category_win_mode=None, settings_synced_at=date(2026, 10, 1),
    point_weights={"pts": 1.0, "reb": 1.2, "ast": 1.5, "stl": 3.0, "blk": 3.0, "tov": -1.0, "fg3m": 0.5,
                   "fgm": 0.4, "fga": -0.45, "ftm": 0.1, "fta": -0.3, "dd": 2.5, "td": 5.0, "oreb": 0.0},
)
cat_league = SimpleNamespace(
    scoring_type="categories", category_win_mode="each_category", settings_synced_at=date(2026, 10, 1),
    point_weights=None,
    categories=[{"key": k, "label": STATS[k].label, "higher_is_better": STATS[k].higher_is_better,
                 "is_rate": STATS[k].is_rate}
                for k in ["fg_pct", "ft_pct", "fg3m", "pts", "reb", "ast", "stl", "blk", "tov", "ato", "dd"]],
)

games, moves = world(7)
write("ledger_points", games, moves, resolve_scoring(points_league))
games, moves = world(11)
write("ledger_categories", games, moves, resolve_scoring(cat_league))
