"""Generate the streamer list's parity fixture from the backend's own code.

Run from fantasy/ with the backend's venv:

    BACKEND=/path/to/backend /path/to/backend/.venv/bin/python tests/fixtures/gen_stream.py

Made-up matchups (seeded): six teams with game nights in the engine, players it prices (a value
per night and a chance per date), and a pool of free agents whose game days come from the backend's
calendar, which now and then differs from the engine's nights (a player traded, a game moved), so
some stay unpriced. Each free agent is priced by `StreamerService._price` on the prices the
backend's `LivePrice` would hold for those nights; the list is ordered by what one pickup is
expected to score (step 4b's order, written out here: Python ordered by the old score); and a day's
list takes the board's swap from `daily_actions_service.suggest_transaction` (with `weigh_drop`, the
drop candidates by `drop_candidates`, the open seat by `has_open_seat`), the rest-of-season prices as
`LivePrice.season.per_game` holds them; and each case's engine players (two it lacks besides) are a
board asking for their rest-of-season prices, as `LivePrice.season.per_game`. Writes
stream_lists.json.gz: the request the backend sends, the engine's side as the test's source reads it,
and what Python answered.
"""

import gzip
import json
import os
import random
import sys
from collections import Counter
from datetime import date, timedelta
from pathlib import Path

BACKEND = Path(os.environ.get("BACKEND", Path(__file__).resolve().parents[4] / "backend")).resolve()
sys.path.insert(0, str(BACKEND))
for _key, _value in (("DATABASE_URL", "postgresql://parity@localhost/parity"), ("CLERK_JWKS_URL", "https://x.invalid"),
                     ("CLERK_SECRET_KEY", "sk_parity"), ("PIPELINE_API_TOKEN", "parity")):
    os.environ.setdefault(_key, _value)

from schemas.lineup_editor import LineupPlayer, LineupState  # noqa: E402
from schemas.streamer import StreamerPlayerResp  # noqa: E402
from services.daily_actions_service import (  # noqa: E402
    MIN_SAMPLE_GAMES, STREAMABLE_RATIO, DropEvidence, drop_candidates, has_open_seat, suggest_transaction,
)
from services.live_prices import LivePrice, Window  # noqa: E402
from services.streamer_service import StreamerService  # noqa: E402

OUT = Path(__file__).parent
TEAMS = ["SAS", "OKC", "LAL", "BOS", "DEN", "NYK"]
BENCH, IR = 12, 13
ACTIVE = [0, 1, 2, 3, 4, 5, 6, 11]
REACH_DAYS = 21


def r2(x):
    return round(x, 2)


def case(rng: random.Random, n: int) -> dict:
    start = date(2026, 12, 14) + timedelta(days=7 * rng.randint(0, 8))
    span = 14 if rng.random() < 0.15 else 7
    today = start + timedelta(days=rng.randint(0, span - 1))
    daily = n % 2 == 1
    if daily:
        target = rng.randint((today - start).days, span - 1)
        on_day = start + timedelta(days=target)
    else:
        target, on_day = None, today

    # the engine: each team's nights, its players' value and chance per night
    nights = {t: sorted(today + timedelta(days=d) for d in range(-3, 45) if rng.random() < 0.5) for t in TEAMS}
    engine = {}
    for i in range(30):
        nba = 100 + i
        team = rng.choice(TEAMS)
        value = r2(rng.uniform(0, 45)) if rng.random() < 0.95 else 0.0
        chance = {}
        for d in nights[team]:
            c = rng.choice([1.0, 1.0, 0.0, r2(rng.random()), 0.85])
            chance[d.isoformat()] = c
        engine[nba] = {"team": team, "value": value, "chance": chance}

    def expected(nba, d):
        p = engine[nba]
        return p["value"] * p["chance"].get(d.isoformat(), 0.0)

    def live_price(nba):
        """What the backend's `LivePrice` holds for him under these prices (None: not priced)."""
        if nba not in engine:
            return None
        left = [d for d in nights[engine[nba]["team"]] if d >= today]
        if not left:
            return None
        days = {d: r2(expected(nba, d)) for d in left if d <= today + timedelta(days=REACH_DAYS)}
        value = 0.0
        for d in left:   # night by night, left to right (Python 3.12's sum() compensates, the engine doesn't)
            value += expected(nba, d)
        return LivePrice(days=days, season=Window(r2(max(value, 0.0)), 0.0, len(left)))

    first_index = (on_day - start).days
    pool, players = [], []
    for i in range(rng.randint(0, 40)):
        espn = 1000 + i
        roll = rng.random()
        nba = rng.randint(100, 129) if roll < 0.8 else (None if roll < 0.9 else 999)
        team = engine[nba]["team"] if nba in engine and rng.random() < 0.9 else rng.choice(TEAMS)
        days = [(d - start).days for d in nights[team] if start <= d < start + timedelta(days=span)]
        if rng.random() < 0.15:   # the calendar and the engine disagree on a night
            extra = rng.randint(0, span - 1)
            days = sorted(set(days) ^ {extra})
        days = [d for d in days if d >= first_index]
        if not days or (daily and target not in days):
            continue
        value = r2(rng.uniform(0, 40)) if rng.random() < 0.9 else None
        free = rng.random() < 0.85
        pos = rng.choice([1, 2, 3, 4, 5, None])
        s = StreamerPlayerResp(player_id=espn, nba_player_id=nba, name=f"FA {espn}", team=team, valid_positions=[],
                               avg_points_last_n=value, avg_points_season=0.0, games_remaining=len(days),
                               has_b2b=False, b2b_game_count=0, game_days=days, streamer_score=0.0, injured=False,
                               acquisition_status="free_agent" if free else "waivers", default_position_id=pos)
        StreamerService._price(s, live_price(nba), start, on_day)
        pool.append(s)
        players.append({"espn_id": espn, "nba_id": nba, "game_days": days, "value": value, "free_agent": free,
                        "default_position": pos})

    # step 4b's order: what one pickup is expected to score; equal figures keep the backend's order
    def key(s):
        avg = s.avg_points_last_n or 0.0
        if not daily:
            return s.live_week if s.live_values is not None else avg * len(s.game_days)
        if s.live_day is not None:
            by_day = dict(zip(s.game_days, s.live_values))
            return s.live_day + by_day.get(target + 1, 0.0)
        return avg + (avg if target + 1 in s.game_days else 0.0)

    order = sorted(pool, key=lambda s: -key(s))
    request = {"mode": "daily" if daily else "week", "start": start.isoformat(), "today": today.isoformat(),
               "on_day": on_day.isoformat(), "target_day": target, "weights": {"pts": 1.0}, "players": players,
               "swap": None}
    expect = {
        "players": [{"espn_id": s.player_id, "projected": s.live_values is not None, "live_values": s.live_values,
                     "live_week": s.live_week, "live_day": s.live_day, "score": round(key(s), 1)} for s in order],
        "swap": None,
    }

    if daily and rng.random() < 0.8:
        counts = {s: rng.choice([1, 1, 2]) for s in ACTIVE}
        counts[BENCH] = rng.randint(2, 4)
        counts[IR] = rng.randint(0, 2)
        seats = sum(v for k, v in counts.items() if k != IR)
        size = seats - (1 if rng.random() < 0.3 else 0)
        roster = []
        for j in range(size):
            espn = 2000 + j
            nba = rng.randint(100, 129) if rng.random() < 0.8 else None
            source = rng.choice(["rolling", "rolling", "baseline", None])
            avg = r2(rng.uniform(0, 40)) if source is not None else 0.0
            roster.append(LineupPlayer(
                player_id=espn, nba_player_id=nba, name=f"P{rng.randint(0, 9)} {espn}", team="SAS",
                lineup_slot_id=BENCH if j % 3 else ACTIVE[j % len(ACTIVE)], lineup_slot="", eligible_slot_ids=[],
                eligible_slots=[], has_game_today=rng.random() < 0.4, locked=rng.random() < 0.1,
                default_position_id=rng.choice([1, 2, 3, 4, 5, None]), avg_points=avg, value_source=source,
            ))
        if roster and rng.random() < 0.3:   # one ruled out and on IR
            roster[0] = roster[0].model_copy(update={"lineup_slot_id": IR})
        limits = {str(p): rng.randint(2, 5) for p in (1, 2, 3, 4, 5) if rng.random() < 0.5}
        state = LineupState(provider="espn", team_name="T", nba_date=on_day.isoformat(),
                            slot_counts={str(k): v for k, v in counts.items()}, players=roster, roster_version="v",
                            fetched_at="2026-12-14T12:00:00", position_limits=limits)
        protected = frozenset(p.player_id for p in roster if rng.random() < 0.1)
        ir_eligible = {}
        candidates = drop_candidates(state, ir_eligible, protected)
        with_evidence = rng.random() < 0.8
        evidence = None
        if with_evidence:
            season = {}
            for p in candidates:
                found = live_price(p.nba_player_id)
                if found is not None and found.season.per_game is not None:
                    season[p.player_id] = found.season.per_game
            evidence = DropEvidence(
                games={p.player_id: rng.randint(0, 6) for p in candidates if rng.random() < 0.8},
                projected={p.player_id: r2(rng.uniform(0, 40)) for p in candidates if rng.random() < 0.7},
                season=season,
            )
        got = suggest_transaction(state, order, ir_eligible=ir_eligible, ratio=STREAMABLE_RATIO, evidence=evidence,
                                  protected=protected, day=target)
        request["swap"] = {
            "open_seat": has_open_seat(state),
            "drops": [{"espn_id": p.player_id, "nba_id": p.nba_player_id, "name": p.name, "value": p.avg_points,
                       "source": p.value_source,
                       "games": evidence.games.get(p.player_id) if evidence is not None else None,
                       "projected": evidence.projected.get(p.player_id) if evidence is not None else None,
                       "default_position": p.default_position_id} for p in candidates],
            "roster": [p.player_id for p in roster],
            "limits": {k: v for k, v in limits.items()},
            "held": {str(k): v for k, v in Counter(p.default_position_id for p in roster
                                                   if p.default_position_id is not None).items()},
            "ratio": STREAMABLE_RATIO,
            "evidence": with_evidence,
            "min_games": MIN_SAMPLE_GAMES,
        }
        expect["swap"] = None if got is None else {
            "pickup": got.pickup.player_id,
            "drop": got.drop.player_id if got.drop is not None else None,
            "drop_value": got.drop_value.value if got.drop_value is not None else None,
            "drop_basis": got.drop_value.basis if got.drop_value is not None else None,
        }

    # a board's rest-of-season prices (`LivePrice.season.per_game`): every engine player and two it lacks
    ids = [*engine, 999, 4242]
    found = {nba: live_price(nba) for nba in ids}
    season = {"request": {"today": today.isoformat(), "weights": {"pts": 1.0}, "players": ids},
              "expect": [{"nba_id": nba, "per_game": f.season.per_game if f is not None else None}
                         for nba, f in found.items()]}

    source = {"known_from": today.isoformat(), "nights": {t: [d.isoformat() for d in ds] for t, ds in nights.items()},
              "players": {str(k): v for k, v in engine.items()}}
    return {"request": request, "source": source, "expect": expect, "season": season}


def main() -> None:
    rng = random.Random(20261213)
    cases = [case(rng, n) for n in range(600)]
    with gzip.open(OUT / "stream_lists.json.gz", "wt") as f:
        json.dump(cases, f, separators=(",", ":"))
    swaps = [c["expect"]["swap"] for c in cases if c["request"]["swap"] is not None]
    print(f"{len(cases)} lists, {sum(len(c['request']['players']) for c in cases)} free agents, "
          f"{len(swaps)} swaps asked, {sum(1 for s in swaps if s)} made, "
          f"{sum(1 for s in swaps if s and s['drop'] is not None)} with a drop")


if __name__ == "__main__":
    main()
