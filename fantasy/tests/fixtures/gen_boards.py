"""
Parity fixtures for the standard boards (step 3a): made-up pools run through the backend's Python,
the daily boards through `DraftBoardService._fetch_inputs` and `services.valuation.daily.build`,
the editor's ranks through `services.valuation.standard.standard_ranks`, written with the request
the data platform sends the features service for the same facts, so `tests/boards.rs` can check
the port against the Python.

Run from the backend's virtualenv, with the backend checkout on the path:

    BACKEND=../../backend python tests/fixtures/gen_boards.py   # from features/fantasy/

`_fetch_inputs` runs as it is, with its reads swapped for the made-up facts: the projection, the
baseline, this season's rows, the morning's live projection, each player's team and the calendar.
Nothing reaches a database. The players are made up (teams T00..T29, players named by number).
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
from types import SimpleNamespace

BACKEND = Path(os.environ.get("BACKEND", Path(__file__).resolve().parents[4] / "backend")).resolve()
sys.path.insert(0, str(BACKEND))
for _key, _value in (("DATABASE_URL", "postgresql://parity@localhost/parity"), ("CLERK_JWKS_URL", "https://x.invalid"),
                     ("CLERK_SECRET_KEY", "sk_parity"), ("PIPELINE_API_TOKEN", "parity")):
    os.environ.setdefault(_key, _value)

from services import draft_board_service as dbs  # noqa: E402
from services import live_projection  # noqa: E402
from services.draft_board_service import DraftBoardService, _SeasonReads  # noqa: E402
from services.draft_congestion import SampleWeek  # noqa: E402
from services.draft_in_season import DatedWeek  # noqa: E402
from services.scoring import pool as scoring_pool  # noqa: E402
from services.scoring.models import StatLine  # noqa: E402
from services.scoring.vocab import DEFAULT_CATEGORIES, DEFAULT_POINT_WEIGHTS, STATS  # noqa: E402
from services.valuation import daily, standard  # noqa: E402

OUT = Path(__file__).resolve().parent
NBA = [f"T{i:02d}" for i in range(30)]
ROW_KEYS = StatLine.ROW_KEYS
SEASON = "2026-27"


def scoring(playoff_weight=None) -> dict:
    cats = []
    for key in DEFAULT_CATEGORIES:
        d = STATS[key]
        cats.append({"key": key, "higher_is_better": d.higher_is_better,
                     "numerator": d.numerator if d.is_rate else None,
                     "denominator": d.denominator if d.is_rate else None})
    out = {"weights": [[k, float(v)] for k, v in DEFAULT_POINT_WEIGHTS.items()], "categories": cats}
    if playoff_weight is not None:
        out["playoff_weight"] = playoff_weight
    return out


def calendar(rnd: random.Random) -> tuple[list[DatedWeek], list[dict], date]:
    """24 weeks from Oct 20, week 17 two weeks long; most days a dozen or so teams."""
    start, weeks, wire = date(2026, 10, 20), [], []
    at = start
    for n in range(1, 25):
        length = 14 if n == 17 else 7
        days = []
        for i in range(length):
            k = 0 if rnd.random() < 0.04 else rnd.choice([4, 6, 8, 10, 12, 14, 16, 18, 20])
            days.append(frozenset(rnd.sample(NBA, k)))
        weeks.append(DatedWeek(start=at, week=SampleWeek(number=n, days=tuple(days))))
        wire.append({"number": n, "start": at.isoformat(), "days": [sorted(d) for d in days]})
        at += timedelta(days=length)
    return weeks, wire, at - timedelta(days=1)


def line(rnd: random.Random, minutes: float, digits: int = 2) -> dict:
    """A plausible per-game line at `minutes`."""
    per = rnd.uniform(0.25, 0.95)
    fga = minutes * rnd.uniform(0.15, 0.6)
    fgm = fga * rnd.uniform(0.38, 0.62)
    fg3a = fga * rnd.uniform(0.0, 0.55)
    fg3m = min(fg3a * rnd.uniform(0.25, 0.42), fgm)
    fta = fga * rnd.uniform(0.05, 0.45)
    ftm = fta * rnd.uniform(0.55, 0.92)
    raw = {
        "min": minutes, "fga": fga, "fgm": fgm, "fg3a": fg3a, "fg3m": fg3m, "fta": fta, "ftm": ftm,
        "pts": 2 * fgm + fg3m + ftm, "reb": minutes * per * rnd.uniform(0.1, 0.45),
        "ast": minutes * rnd.uniform(0.03, 0.3), "stl": minutes * rnd.uniform(0.01, 0.06),
        "blk": minutes * rnd.uniform(0.0, 0.08), "tov": minutes * rnd.uniform(0.02, 0.1),
    }
    return {k: round(raw[k], digits) for k in ROW_KEYS}


def stat_rec(pid: int, stats: dict, **extra) -> SimpleNamespace:
    player = SimpleNamespace(name=f"Player {pid}", espn_id=pid + 50000, name_normalized=f"player {pid}", position="G")
    return SimpleNamespace(player_id=pid, player=player, **stats, **extra)


class _Field:
    def in_(self, _values):
        return None


class _Query:
    def __init__(self, rows):
        self.rows = rows

    def where(self, *_):
        return self.rows


def daily_case(seed: int, *, in_season: bool, live: bool, shadow_note: str = "") -> dict:
    rnd = random.Random(seed)
    dated, wire, last = calendar(rnd)
    today = date(2026, 12, 11)
    ids = list(range(1001, 1001 + 360))
    projected = [p for p in ids if rnd.random() < 0.82]
    baseline_ids = [p for p in ids if rnd.random() < 0.85]
    team_of = {p: rnd.choice(NBA) for p in ids}

    # the preseason projection, and last season's rows behind some of it
    projections, wire_proj = [], []
    for p in projected:
        stats = line(rnd, round(rnd.uniform(8, 37), 2))
        gp = None if rnd.random() < 0.05 else rnd.randint(30, 80)
        raw = {}
        if rnd.random() < 0.3:
            raw = {"dd_rate": round(rnd.uniform(0, 0.6), 3), "td_rate": round(rnd.uniform(0, 0.1), 3)}
        projections.append(stat_rec(p, stats, projected_gp=gp, raw=raw))
    baseline = []
    for p in baseline_ids:
        gp = rnd.randint(12, 82)
        totals = {k: round(v * gp, 1) for k, v in line(rnd, rnd.uniform(10, 36)).items()}
        rec = stat_rec(p, totals, team_id=team_of[p], fpts=round(rnd.uniform(5, 50) * gp, 1), season="2025-26")
        baseline.append(scoring_pool._season_row(rec, gp))
    base_team = {row.id: row.team for row in baseline}
    for rec in projections:
        wire_proj.append({"player_id": rec.player_id, "line": {k: getattr(rec, k) for k in ROW_KEYS},
                          "projected_gp": rec.projected_gp, "dd_rate": rec.raw.get("dd_rate"),
                          "td_rate": rec.raw.get("td_rate"), "team": base_team.get(rec.player_id)})

    # where each player plays now: most where they did, a few traded, some with no profile
    current = {}
    for p in ids:
        r = rnd.random()
        if r < 0.08:
            continue
        current[p] = rnd.choice(NBA) if r < 0.14 else team_of[p]

    # this season so far
    season_rows, wire_season = [], []
    for p in ids:
        if rnd.random() < 0.15:
            continue
        gp = rnd.randint(0, 24)
        totals = {k: round(v * gp, 0 if k != "min" else 1) for k, v in line(rnd, rnd.uniform(6, 38)).items()}
        fpts = round(sum(w * totals.get(k, 0.0) for k, w in DEFAULT_POINT_WEIGHTS.items()), 1)
        team = current.get(p) or team_of[p]
        rec = stat_rec(p, totals, team_id=team, fpts=fpts, season=SEASON)
        if gp >= 1:
            season_rows.append(scoring_pool._season_row(rec, gp))
        wire_season.append({"player_id": p, "gp": gp, "totals": totals, "fpts": fpts, "team": team})

    # the morning's live projection
    snapshot, wire_live = None, None
    if live:
        players, rows = {}, []
        for p in ids:
            if rnd.random() < 0.12:
                continue
            team = current.get(p) or team_of[p]
            if rnd.random() < 0.03:
                team = "XXX"   # a team the calendar doesn't carry
            kind = rnd.random()
            if kind < 0.12:
                back = today + timedelta(days=rnd.randint(2, 70))
                timeline = [[today.isoformat(), (back - timedelta(days=1)).isoformat(), rnd.randint(1, 30), 0.0, 0.0, 1.0],
                            [back.isoformat(), last.isoformat(), rnd.randint(5, 50), round(rnd.uniform(0.6, 1), 3), 28.0, 1.0]]
            elif kind < 0.16:
                timeline = [[today.isoformat(), last.isoformat(), 55, 0.0, 0.0, 1.0]]
            elif kind < 0.18:
                timeline = []
            else:
                timeline = [[today.isoformat(), last.isoformat(), rnd.randint(40, 62), round(rnd.uniform(0.7, 1), 3), 30.0, 1.05]]
            stats = line(rnd, round(rnd.uniform(6, 38), 2), digits=3)
            rec = SimpleNamespace(**stats)
            players[p] = live_projection.LivePlayer(
                player_id=p, name=f"Player {p}", espn_id=p + 50000, name_normalized=f"player {p}",
                team=team, line=StatLine.from_row(rec), games=50.0,
                timeline=live_projection.parse_timeline(timeline))
            rows.append({"player_id": p, "team": team, "line": stats, "timeline": timeline})
        as_of = today - timedelta(days=rnd.choice([0, 0, 1]))
        snapshot = live_projection.LiveSnapshot(as_of=as_of, version="parity", players=players)
        wire_live = {"as_of": as_of.isoformat(), "rows": rows}

    reads = _SeasonReads(first_day=today, rows=season_rows, as_of=today - timedelta(days=1), injuries={},
                         calendar=tuple(dated), live=snapshot) if in_season else None

    profiles = [SimpleNamespace(player_id=p, team_id=t) for p, t in current.items()]
    names = [SimpleNamespace(id=p, name=f"Player {p}", position="G", espn_id=p + 50000) for p in ids]
    patches = {
        (dbs, "load_baseline_pool"): lambda walk_back=False: list(baseline),
        (DraftBoardService, "_latest_projections"): staticmethod(lambda season, source="espn": (
            (date(2026, 10, 15), list(projections)) if source == "cv" else (None, []))),
        (DraftBoardService, "_season_reads"): staticmethod(lambda session_id, season, live_source="cv_live": reads),
        (DraftBoardService, "_calendar_weeks"): staticmethod(lambda: tuple(dw.week for dw in dated)),
        (dbs, "DraftMarket"): SimpleNamespace(latest_for_season=lambda season: []),
        (dbs, "Player"): SimpleNamespace(select=lambda *a: _Query(names), id=_Field(), name=None, position=None,
                                         espn_id=None),
        (dbs, "PlayerProfile"): SimpleNamespace(select=lambda *a: _Query(profiles), player=_Field(), team=None),
    }
    saved = {}
    for (owner, name), value in patches.items():
        saved[(owner, name)] = owner.__dict__[name] if isinstance(owner, type) else getattr(owner, name)
        setattr(owner, name, value)
    try:
        inputs = DraftBoardService._fetch_inputs(frozenset(), None)
        boards = daily.build(inputs, today)
    finally:
        for (owner, name), value in saved.items():
            setattr(owner, name, value)

    request = {
        "season": SEASON, "today": today.isoformat(), "in_season": in_season, "calendar": wire,
        "scoring": scoring(), "projections": wire_proj,
        "season_rows": wire_season if in_season else [],
        "current_team": {str(p): t for p, t in current.items()},
        "live": wire_live if in_season else None,
    }
    expected = {
        "as_of": boards.as_of.isoformat(), "in_season": boards.in_season, "model": boards.model,
        "live_as_of": boards.live_as_of.isoformat() if boards.live_as_of else None,
        "players": [
            {"player_id": p.player_id, "line_source": p.line_source, "team": p.team, "season_gp": p.season_gp,
             "points": dataclasses.asdict(p.points), "categories": dataclasses.asdict(p.categories)}
            for p in boards.players
        ],
    }
    return {"note": shadow_note, "request": request, "expected": expected}


def standard_case(seed: int) -> dict:
    rnd = random.Random(seed)
    dated, wire, _ = calendar(rnd)
    lines, wire_players = [], []
    for p in range(2001, 2001 + 420):
        stats = line(rnd, round(rnd.uniform(6, 37), 2))
        games = None if rnd.random() < 0.06 else rnd.choice([round(rnd.uniform(20, 82), 1), 64.5, 65.5, 70.0])
        team = None if rnd.random() < 0.05 else rnd.choice(NBA + ["XXX"])
        dd = round(rnd.uniform(0, 0.5), 3) if rnd.random() < 0.25 else None
        lines.append(standard.ProjectedLine(player_id=p, line=stats, games=games, team=team, dd_rate=dd, td_rate=None))
        wire_players.append({"player_id": p, "line": stats, "games": games, "team": team, "dd_rate": dd})
    # a player sent twice keeps his last line
    again = dict(wire_players[7], line=line(rnd, 30.0))
    lines.append(standard.ProjectedLine(player_id=again["player_id"], line=again["line"], games=again["games"],
                                        team=again["team"], dd_rate=again["dd_rate"]))
    wire_players.append(again)
    weight = 3.0
    ranks = standard.standard_ranks(lines, tuple(dw.week for dw in dated), weight)
    return {
        "request": {"calendar": wire, "scoring": scoring(weight), "players": wire_players},
        "expected": {
            "playoff_weeks": list(standard.standard_playoff_weeks(tuple(dw.week for dw in dated))),
            "players": [dataclasses.asdict(r) for r in ranks],
        },
    }


def write(name: str, case: dict) -> None:
    with gzip.open(OUT / f"{name}.json.gz", "wt") as f:
        json.dump(case, f, separators=(",", ":"))
    print(name, len(case["expected"]["players"]), "players")


if __name__ == "__main__":
    write("boards_live", daily_case(31, in_season=True, live=True))
    write("boards_blend", daily_case(32, in_season=True, live=False))
    write("boards_preseason", daily_case(33, in_season=False, live=False))
    write("boards_standard", standard_case(34))
