"""Generate the day planner's parity fixture from the backend's own planner.

Run from fantasy/ with the backend's venv:

    BACKEND=/path/to/backend /path/to/backend/.venv/bin/python tests/fixtures/gen_day.py

Made-up boards (seeded): ESPN's slots with random league slot counts, eligibility, games,
locks, ESPN statuses and injury flags, our verdicts on some players (an OUT -> DOUBTFUL
upgrade among them), values with ties, Dime's pins and expected misses. Each board is planned
by `services.lineup_planner` and `services.steering` as the backend's callers plan it: the fill
(`steering.fill_with`, over `ir_first`'s board where asked), IR (`plan_ir` with `plays_today`
of the asked board) and the late-scratch reaction (`plan_reaction`). Writes day_boards.json.gz:
the request the backend sends (with no weights, so every player keeps his value, as Python did)
and the plans Python made.
"""

import gzip
import json
import os
import random
import sys
from dataclasses import replace
from datetime import date
from pathlib import Path

BACKEND = Path(os.environ.get("BACKEND", Path(__file__).resolve().parents[4] / "backend")).resolve()
sys.path.insert(0, str(BACKEND))
for _key, _value in (("DATABASE_URL", "postgresql://parity@localhost/parity"), ("CLERK_JWKS_URL", "https://x.invalid"),
                     ("CLERK_SECRET_KEY", "sk_parity"), ("PIPELINE_API_TOKEN", "parity")):
    os.environ.setdefault(_key, _value)

from cv_core import espn_vocab  # noqa: E402

from services import steering  # noqa: E402
from services.lineup_planner import (  # noqa: E402
    ACTIVE_SLOT_IDS, BENCH_SLOT_ID, DOUBTFUL_STATUSES, IR_SLOT_ID, IR_STATUSES, OUT_STATUSES, UNTOUCHABLE_SLOT_IDS,
    PlannerPlayer, ir_first, plan_fill, plan_ir, plan_reaction, plays_today,
)

OUT = Path(__file__).parent
DAY = date(2026, 12, 14)
CASES = 900
STATUSES = [None, None, None, "ACTIVE", "OUT", "OUT", "DOUBTFUL", "QUESTIONABLE", "DAY_TO_DAY", "SUSPENSION",
            "INJURY_RESERVE", "O"]
VERDICTS = ["OUT", "DOUBTFUL", "QUESTIONABLE", "DAY_TO_DAY", "PROBABLE", "ACTIVE"]
# ESPN's position slots and the multi-position ones each player's positions open
POSITIONS = {0: [0, 5, 11], 1: [1, 5, 7, 11], 2: [2, 6, 7, 8, 11], 3: [3, 6, 9, 10, 11], 4: [4, 9, 10, 11]}


def rules() -> dict:
    return {
        "active": sorted(espn_vocab.ACTIVE_SLOT_IDS), "bench": espn_vocab.BENCH_SLOT_ID, "ir": espn_vocab.IR_SLOT_ID,
        "untouchable": sorted(UNTOUCHABLE_SLOT_IDS), "out": sorted(OUT_STATUSES), "ir_statuses": sorted(IR_STATUSES),
        "doubtful": sorted(DOUBTFUL_STATUSES),
    }


def slot_counts(rng: random.Random) -> dict[int, int]:
    counts = {s: 0 for s in sorted(ACTIVE_SLOT_IDS)}
    for s in (0, 1, 2, 3, 4):
        counts[s] = rng.choice([0, 1, 1, 1, 2])
    for s in (5, 6, 11):
        counts[s] = rng.choice([0, 1, 1, 2, 3])
    for s in (7, 8, 9, 10):
        counts[s] = rng.choice([0, 0, 0, 1])
    counts[BENCH_SLOT_ID] = rng.randint(1, 5)
    counts[IR_SLOT_ID] = rng.choice([0, 1, 1, 2, 3])
    return {s: n for s, n in counts.items() if n or s in (BENCH_SLOT_ID, IR_SLOT_ID)}


def board(rng: random.Random, counts: dict[int, int]) -> list[dict]:
    seats = [s for s, n in counts.items() if s in ACTIVE_SLOT_IDS for _ in range(n)]
    rng.shuffle(seats)
    seats = seats[:rng.randint(max(len(seats) - 3, 0), len(seats))]           # some active slots left empty
    seats += [BENCH_SLOT_ID] * rng.randint(0, counts[BENCH_SLOT_ID] + 2)
    seats += [IR_SLOT_ID] * rng.randint(0, counts[IR_SLOT_ID])
    players = []
    locks = rng.choice([0.05, 0.08, 0.3])   # some boards mid-slate, with many games under way
    for i, seat in enumerate(seats):
        positions = rng.sample(sorted(POSITIONS), rng.choice([1, 1, 2, 2, 3]))
        eligible = sorted({s for p in positions for s in POSITIONS[p]} | {BENCH_SLOT_ID, IR_SLOT_ID})
        if seat in ACTIVE_SLOT_IDS and seat not in eligible:
            eligible = sorted(set(eligible) | {seat})
        status = rng.choice(STATUSES)
        injured = status in ("OUT", "INJURY_RESERVE", "O") and rng.random() < 0.8 or rng.random() < 0.05
        players.append({
            "player_id": 3_000_000 + i * 7 + rng.randint(0, 6), "nba_id": None,
            # a few names repeat, so the name tie-break and then the board's order decide
            "name": rng.choice(["Victor", "Stephon", "Amen", "Jeremy", "Devin", "Keldon", "Harrison", "Chris"])
                    + " " + rng.choice(["A", "B", "C", "D", "E", "F", "G"]),
            "slot_id": seat, "eligible_slot_ids": eligible, "has_game": rng.random() < 0.6,
            "locked": rng.random() < locks, "injured": injured,
            "status": status,
            # ties on purpose: half-point steps
            "value": round(rng.uniform(0, 40) * 2) / 2,
        })
    for p in players:
        p["game_note"] = f"vs LAL · 7:{rng.randint(10, 59)} PM" if p["has_game"] and rng.random() < 0.9 else None
        if rng.random() < 0.3:
            v = rng.choice(VERDICTS)
            previous = rng.choice([None, "OUT", "DOUBTFUL", "QUESTIONABLE"]) if v == "DOUBTFUL" else rng.choice([None, None, "OUT"])
            p["verdict"] = {"status": v, "previous": previous}
    return players


def planner(p: dict, verdicts: bool) -> PlannerPlayer:
    status, previous = p["status"], None
    if verdicts and p.get("verdict"):
        status, previous = p["verdict"]["status"], p["verdict"]["previous"]
    return PlannerPlayer(player_id=p["player_id"], name=p["name"], slot_id=p["slot_id"],
                         eligible_slot_ids=frozenset(p["eligible_slot_ids"]), has_game=p["has_game"],
                         injury_status=status, locked=p["locked"], value=p["value"], game_note=p["game_note"],
                         injured=p["injured"], previous_status=previous)


def move(m) -> dict:
    return {"player_id": m.player_id, "from_slot_id": m.from_slot_id, "to_slot_id": m.to_slot_id, "role": m.role,
            "note": m.note}


def plan(pl) -> dict:
    return {"moves": [move(m) for m in pl.moves],
            "unfilled": [{"player_id": u.player_id, "name": u.name, "slot_id": u.slot_id, "reason": u.reason}
                         for u in pl.unfilled],
            "summary": pl.summary}


def case(seed: int) -> dict:
    rng = random.Random(seed)
    counts = slot_counts(rng)
    players = board(rng, counts)
    espn = [planner(p, False) for p in players]
    verdict = [planner(p, True) for p in players]
    on = {"espn": espn, "verdicts": verdict}

    pinned = [p["player_id"] for p in players if rng.random() < 0.08]
    sitting = [p["player_id"] for p in players if rng.random() < 0.08]
    holds = ([steering.Hold(id=i, kind=steering.PIN, player_id=pid, starts_on=DAY, ends_on=DAY)
              for i, pid in enumerate(pinned)]
             + [steering.Hold(id=100 + i, kind=steering.OVERRIDE, player_id=pid, starts_on=DAY, ends_on=DAY, share=0.0)
                for i, pid in enumerate(sitting)])

    request = {"day": DAY.isoformat(), "weights": None, "rules": rules(),
               "slot_counts": {str(k): v for k, v in counts.items()}, "players": players,
               "pinned": pinned, "sitting": sitting}
    expected: dict = {}

    ir = None
    if rng.random() < 0.6:
        playing = rng.choice(["espn", "verdicts"])
        request["ir"] = {"playing": playing}
        ir = plan_ir(espn, counts, playing=plays_today(on[playing]))
        expected["ir"] = [{"kind": a.kind, "player_id": a.player_id, "move": move(a.move) if a.move else None,
                           "blocked_reason": a.blocked_reason} for a in ir]
    if rng.random() < 0.85:
        statuses = rng.choice(["espn", "verdicts"])
        first = ir is not None and rng.random() < 0.7
        request["fill"] = {"statuses": statuses, "ir_first": first}
        fill_board = ir_first(on[statuses], ir) if first else on[statuses]
        expected["fill"] = plan(steering.fill_with(fill_board, counts, holds, DAY))
    if players and rng.random() < 0.5:
        trigger = rng.choice(players)["player_id"]
        statuses = rng.choice(["espn", "verdicts"])
        request["reaction"] = {"trigger_player_id": trigger, "statuses": statuses}
        expected["reaction"] = plan(plan_reaction(on[statuses], counts, trigger))
    return {"seed": seed, "request": request, "expected": expected}


def main() -> None:
    cases = [case(seed) for seed in range(CASES)]
    with gzip.open(OUT / "day_boards.json.gz", "wt") as f:
        json.dump(cases, f, separators=(",", ":"))
    moves = sum(len(c["expected"].get("fill", {}).get("moves", [])) for c in cases)
    reacted = sum(1 for c in cases if c["expected"].get("reaction", {}).get("moves"))
    ir = sum(len(c["expected"].get("ir", [])) for c in cases)
    print(f"{len(cases)} boards: {moves} fill moves, {ir} IR actions, {reacted} reactions with moves")


if __name__ == "__main__":
    main()
