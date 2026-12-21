"""
Record what the data platform's Python model answers for made-up leagues, for `tests/preseason.rs`
to hold the engine's preseason projection to (step 6b of "Facts in Python, processing in Rust").

    DATA_PLATFORM=../../data-platform python3.12 engine/tests/preseason/gen.py

It imports the Python copy of the model from that checkout (`fits/projection_model.py`, and the
shapes it reads, `services/projection_shapes.py`) and nothing else of it: the model is pure.
Python 3.12 or newer, as the data platform runs: `sum()` of floats is compensated from 3.12 on,
and the engine adds the same way. Every case is a request as the data platform sends it and the
answer as the engine gives it, the figures unrounded. The leagues are made up (seeded), the
coefficients of the first cases are the fitted file as it stands.

The Python copy is not deleted (step 6c found the offline coefficient fits measure it, so it
moved out of the data platform's service into `fits/` instead). So this file is never frozen: a
rule changed in the engine is changed in the copy too, and the leagues are recorded again, which
is what keeps the fits measuring the model in use.
"""

from __future__ import annotations

import gzip
import json
import os
import random
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
DATA_PLATFORM = Path(os.environ.get("DATA_PLATFORM", HERE.parents[3] / "data-platform")).resolve()
sys.path.insert(0, str(DATA_PLATFORM))

from fits.projection_model import project_breakdown  # noqa: E402
from services.projection_shapes import (  # noqa: E402
    LINE_KEYS,
    RATE_KEYS,
    Adjustment,
    Coefficients,
    EspnLine,
    HistoryRow,
)

OUT = HERE / "leagues.json.gz"
TOTAL_KEYS = RATE_KEYS + ("dd2", "td3")
FITTED = json.loads((DATA_PLATFORM / "static" / "cv_projection_coefficients.json").read_text())


def coefficients_doc(doc: dict) -> dict:
    """The coefficients as a request carries them: what the model reads, under the file's names."""
    c = Coefficients.from_json(doc)
    return {
        "version": c.version, "curve": {b: dict(step) for b, step in c.curve.items()},
        "gp_beta": list(c.gp_beta), "weights": list(c.weights),
        "reg_minutes": c.reg_minutes, "reg_games": c.reg_games, "gp_mean": c.gp_mean,
        "gp_shrink": c.gp_shrink, "espn_weight": c.espn_weight, "rookie_gp_mean": c.rookie_gp_mean,
    }


def season_row(rng: random.Random, pid: int, season: int, *, born: float | None, entered: int | None,
               minutes: float | None = None) -> dict:
    gp = rng.randint(1, 82)
    mpg = rng.uniform(3.0, 37.0)
    played = round(gp * mpg, 1) if minutes is None else minutes
    big, maker, scorer = rng.random(), rng.random(), rng.uniform(0.2, 1.0)
    fga = played * scorer * rng.uniform(0.25, 0.6)
    fgm = fga * rng.uniform(0.38, 0.62)
    fg3a = fga * rng.uniform(0.0, 0.55)
    fg3m = fg3a * rng.uniform(0.25, 0.44)
    fta = fga * rng.uniform(0.1, 0.5)
    ftm = fta * rng.uniform(0.5, 0.92)
    oreb = played * big * 0.12
    dreb = played * rng.uniform(0.05, 0.3)
    totals = {
        "pts": 2 * fgm + fg3m + ftm, "reb": oreb + dreb, "ast": played * maker * 0.3,
        "stl": played * rng.uniform(0.01, 0.06), "blk": played * big * 0.08, "tov": played * rng.uniform(0.02, 0.12),
        "fgm": fgm, "fga": fga, "fg3m": fg3m, "fg3a": fg3a, "ftm": ftm, "fta": fta, "oreb": oreb, "dreb": dreb,
        "dd2": rng.randint(0, gp // 2), "td3": rng.randint(0, gp // 20),
    }
    # box-score totals are whole numbers; the float ones keep the sums from being exact by luck
    totals = {k: float(round(v)) if rng.random() < 0.7 else round(v, 3) for k, v in totals.items()}
    return {
        "player_id": pid, "season": season, "gp": gp, "minutes": played, "totals": totals,
        "age": None if born is None else round(season - born, 1), "from_year": entered,
    }


def espn_line(rng: random.Random, pid: int) -> dict:
    minutes = round(rng.uniform(8.0, 36.0), 1)
    per_game = {k: round(rng.uniform(0.1, 1.0) * minutes * w, 1) for k, w in zip(
        LINE_KEYS, (0.75, 0.3, 0.22, 0.04, 0.03, 0.09, 0.27, 0.58, 0.07, 0.2, 0.13, 0.17))}
    return {"player_id": pid, "per_game": per_game, "minutes": minutes, "games": float(rng.randint(35, 78))}


def adjustment(rng: random.Random, pid: int, kind: int) -> dict:
    base = {"player_id": pid, "id": rng.randint(1, 9000), "minutes": None, "games": None,
            "games_available": None, "usage": None, "rates": {}}
    if kind % 7 == 0:
        base["minutes"] = round(rng.uniform(10.0, 38.0), 1)
    if kind % 7 == 1:
        base["games"] = float(rng.randint(0, 82))
    if kind % 7 == 2:
        base["games_available"] = float(rng.randint(0, 82))
    if kind % 7 == 3:
        base |= {"games": float(rng.randint(20, 82)), "games_available": float(rng.randint(0, 70))}
    if kind % 7 == 4:
        base["usage"] = round(rng.uniform(0.6, 1.5), 2)
    if kind % 7 == 5:
        base["rates"] = {k: round(rng.uniform(0.5, 2.0), 2) for k in rng.sample(LINE_KEYS, rng.randint(1, 4))}
    if kind % 7 == 6:
        base |= {"minutes": round(rng.uniform(0.0, 40.0), 1), "usage": round(rng.uniform(0.8, 1.2), 2),
                 "games_available": float(rng.randint(10, 82)), "rates": {"blk": 1.1, "fg3m": 0.9}, "id": None}
    return base


def league(seed: int, target: int, players: int, coefficients: dict) -> dict:
    """A made-up league: veterans with one to three seasons in the window (and some outside it),
    rookies ESPN alone projects, players ESPN skips, retired players, and names on the roster
    nobody knows anything about."""
    rng = random.Random(seed)
    history, espn, adjustments, roster = [], [], [], []
    ids = rng.sample(range(1000, 9000000), players)
    for n, pid in enumerate(ids):
        kind = rng.random()
        born = None if rng.random() < 0.08 else target - rng.choice([19, 20, 21, 22.5, 23.5, 24.5, 25, 27, 28.5, 31, 34.5, 36, 39, 41])
        entered = None if rng.random() < 0.08 else target - rng.choice([-1, 0, 1, 2, 3, 4, 5, 9, 15])
        if kind < 0.78:                         # a veteran
            seasons = [s for s in (target - 5, target - 4, target - 3, target - 2, target - 1, target)
                       if rng.random() < 0.72]
            for s in seasons:
                idle = rng.random() < 0.06      # a row with no minutes is no season
                history.append(season_row(rng, pid, s, born=born, entered=entered, minutes=0.0 if idle else None))
            if seasons and rng.random() < 0.04:  # the same season twice: two rows, both read
                history.append(season_row(rng, pid, seasons[-1], born=born, entered=entered))
        if kind >= 0.70 or rng.random() < 0.75:  # ESPN projects him
            line = espn_line(rng, pid)
            quirk = rng.random()
            if quirk < 0.04:
                line["minutes"] = 0.0
            elif quirk < 0.07:
                line["minutes"] = None
            elif quirk < 0.12:
                line["games"] = None
            elif quirk < 0.15:
                line["games"] = 0.0
            espn.append(line)
        if rng.random() < 0.88:                 # in the league now
            roster.append(pid)
        if rng.random() < 0.3:
            adjustments.append(adjustment(rng, pid, n))
    roster += [9100000 + k for k in range(3)]    # on a roster, with no history and no line
    rng.shuffle(history)                         # the order rows arrive in is the order they are added in
    return {"target": target, "coefficients": coefficients, "history": history, "espn": espn,
            "adjustments": adjustments, "roster": roster}


def answer(request: dict) -> dict:
    """What the Python model makes of a request, in the engine's answer shape."""
    history: dict[int, list[HistoryRow]] = {}
    for r in request["history"]:
        history.setdefault(r["player_id"], []).append(HistoryRow(
            player_id=r["player_id"], season=r["season"], gp=r["gp"], minutes=r["minutes"],
            totals=dict(r["totals"]), age=r["age"], from_year=r["from_year"],
        ))
    espn = {e["player_id"]: EspnLine(per_game=dict(e["per_game"]), minutes=e["minutes"], games=e["games"])
            for e in request["espn"]}
    adjustments = {a["player_id"]: Adjustment(
        id=a["id"], minutes=a["minutes"], games=a["games"], games_available=a["games_available"],
        usage=a["usage"], rates=dict(a["rates"]),
    ) for a in request["adjustments"]}
    c = request["coefficients"]
    coeffs = Coefficients(
        curve=c["curve"], gp_beta=tuple(c["gp_beta"]), weights=tuple(c["weights"]), reg_minutes=c["reg_minutes"],
        reg_games=c["reg_games"], gp_mean=c["gp_mean"], gp_shrink=c["gp_shrink"], espn_weight=c["espn_weight"],
        rookie_gp_mean=c["rookie_gp_mean"], version=c["version"],
    )
    lines = project_breakdown(request["target"], history, espn, adjustments, request["roster"], coeffs)

    def stage(p):
        return {"minutes": p.minutes, "games": p.games, "per_game": dict(p.per_game),
                "dd_rate": p.dd_rate, "td_rate": p.td_rate}

    players = [{
        "player_id": b.player_id,
        "statistical": stage(b.statistical) if b.statistical is not None else None,
        "blended": stage(b.blended),
        "final": stage(b.final),
        "age": b.final.components.get("age"),
        "seasons": b.final.components.get("seasons"),
        "espn_weight": b.final.components.get("espn_weight"),
        "adjustment_id": b.final.components.get("adjustment_id"),
    } for b in lines]
    projected = {b.player_id for b in lines}
    return {"target": request["target"], "version": coeffs.version, "players": players,
            "skipped": sorted(set(request["roster"]) - projected)}


def cases() -> list[tuple[str, dict]]:
    fitted = coefficients_doc(FITTED)
    out = [
        ("a league on the fitted coefficients", league(11, 2026, 520, fitted)),
        ("a small league", league(12, 2026, 40, fitted)),
        ("one player", league(13, 2026, 1, fitted)),
        ("two players", league(14, 2026, 2, fitted)),
        ("the short seasons in the window", league(15, 2021, 160, fitted)),
        ("one short season in the window", league(16, 2022, 160, fitted)),
        ("ESPN weighted at nothing", league(17, 2026, 120, fitted | {"espn_weight": 0.0})),
        ("ESPN weighted at everything", league(18, 2026, 120, fitted | {"espn_weight": 1.0})),
        # the backtest's baseline: last season alone, no regression, so a player whose only
        # seasons are older has no statistical line at all
        ("last season alone", league(19, 2026, 160, fitted | {
            "weights": [1.0, 0.0, 0.0], "reg_minutes": 0.0, "reg_games": 0.0, "version": "last-season"})),
        ("no curve, and fewer games coefficients than features", league(20, 2026, 120, fitted | {
            "curve": {}, "gp_beta": [0.3, 0.4, 0.1], "weights": [5.0, 4.0, 3.0, 2.0], "gp_shrink": 0.0,
            "version": "bare"})),
        ("a curve of two buckets", league(21, 2026, 120, fitted | {
            "curve": {"exp1": {"pts": 1.2, "MPG": 2.5, "n": 12.0}, "age27": {"MPG": -1.0}, "age30": {}},
            "version": "two-buckets"})),
        ("nobody rostered", league(22, 2026, 30, fitted) | {"roster": []}),
        ("no history at all", league(23, 2026, 60, fitted) | {"history": []}),
        ("no ESPN line at all", league(24, 2026, 60, fitted) | {"espn": [], "adjustments": []}),
    ]
    # the same players twice over: every figure ties, and the quartiles fall by player id
    twins = league(25, 2026, 16, fitted)
    for row in list(twins["history"]):
        twins["history"].append(row | {"player_id": row["player_id"] + 1})
    twins["roster"] += [pid + 1 for pid in twins["roster"]]
    out.append(("every player has a twin", twins))
    return out


def main() -> None:
    recorded = [{"name": name, "request": request, "answer": answer(request)} for name, request in cases()]
    payload = json.dumps({"cases": recorded}, separators=(",", ":"), allow_nan=False).encode()
    with gzip.GzipFile(OUT, "wb", mtime=0) as f:
        f.write(payload)
    players = sum(len(case["answer"]["players"]) for case in recorded)
    print(f"{OUT.name}: {len(recorded)} cases, {players} projections, {len(payload) / 1e6:.1f} MB before gzip")


if __name__ == "__main__":
    main()
