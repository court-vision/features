"""
Parity fixtures for the Draft lab (steps 5a and 5b): made-up rooms run through the backend's
Python, written with the request the backend sends the features service for the same facts, so the
Rust tests can check the port against the Python.

FROZEN since step 5d, which deleted the Python this runs (the board, the recap, the mock seats'
picker). Backend commit fa0fdd3 is the last that has it, so this script runs only against a
checkout of that commit, and makes the same cases again:

    git -C ../../backend worktree add /tmp/backend-fa0fdd3 fa0fdd3
    BACKEND=/tmp/backend-fa0fdd3 python tests/fixtures/gen_draft.py        # from features/fantasy/

The fixtures in the repository pin those answers as the Python gave them. A rule changed on purpose
from here on is stated by hand (`tests/draft_rules.rs`), and the cases it moves are dropped or
re-recorded in the same change. What follows describes the script as it ran.

- The board (`draft_*`, checked by `tests/draft.rs`): `DraftBoardService._fetch_inputs` and
  `_build_board`, against `services.draft_board_engine.fetch_facts` and `request_of`.
- The recap (`recap_*`, `tests/recap.rs`): `DraftRecapService._build`, against
  `services.draft_recap_engine.request_of`.
- The mock seats (`mock_*`, `tests/mock.rs`): `services.draft_mock_service.simulate` over the pool
  the service read (`_market_pool`, or `_value_pool` with no market snapshot), against that
  module's `request_of`.

Run from the backend's virtualenv, with the backend checkout on the path:

    BACKEND=../../backend python tests/fixtures/gen_draft.py                # from features/fantasy/
    BACKEND=../../backend python tests/fixtures/gen_draft.py recap mock     # only those

Both paths run as they are, with their reads swapped for the made-up facts: the projection, the
baseline, this season's rows, the morning's live projection, ESPN's market snapshot, each player's
team and position, the room's picks and the calendar. Nothing reaches a database. The players are
made up (teams T00..T29, players named by number).

A board fixture holds `request` (what the backend posts), `live` (the live projection's rows as the
route reads them off the engine's state; null where a board stands without one) and `expected`
(the Python board: `DraftBoardResp` as JSON). A recap fixture holds the same three for the recap
(`DraftRecapResp`). A mock fixture holds `live` and `cases`: each a `request` for one advance and
the picks the Python made (`expected`).
"""

from __future__ import annotations

import dataclasses
import gzip
import json
import os
import random
import sys
from datetime import date, datetime, timedelta
from pathlib import Path
from types import SimpleNamespace

BACKEND = Path(os.environ.get("BACKEND", Path(__file__).resolve().parents[4] / "backend")).resolve()
sys.path.insert(0, str(BACKEND))
SEASON = "2026-27"
# The rooms are of this season whatever day they are regenerated: the backend's settings would
# otherwise take today's season (or a developer's own NBA_SEASON)
os.environ["NBA_SEASON"] = SEASON
for _key, _value in (("DATABASE_URL", "postgresql://parity@localhost/parity"), ("CLERK_JWKS_URL", "https://x.invalid"),
                     ("CLERK_SECRET_KEY", "sk_parity"), ("PIPELINE_API_TOKEN", "parity")):
    os.environ.setdefault(_key, _value)

from db.models.nba.daily_rankings import BOARD_CATEGORIES, BOARD_POINTS  # noqa: E402
from services import draft_board_engine, draft_live, live_projection  # noqa: E402
from services import draft_mock_service as dms  # noqa: E402
from services import draft_recap_engine  # noqa: E402
from services import draft_board_service as dbs  # noqa: E402
from services.draft_board_service import BoardSession, DraftBoardService, _Picks, _SeasonReads  # noqa: E402
from services.draft_congestion import SampleWeek  # noqa: E402
from services.draft_in_season import DatedWeek  # noqa: E402
from services.draft_market import rank_type_for  # noqa: E402
from services.draft_recap import RecapPick  # noqa: E402
from services.draft_recap_service import DraftRecapService  # noqa: E402
from services.draft_service import draft_front, pick_placement  # noqa: E402
from services.scoring import pool as scoring_pool  # noqa: E402
from services.scoring.models import StatLine  # noqa: E402
from services.scoring.resolver import resolve_scoring_for_room  # noqa: E402
from services.scoring.vocab import DEFAULT_POINT_WEIGHTS  # noqa: E402

OUT = Path(__file__).resolve().parent
NBA = [f"T{i:02d}" for i in range(30)]
ROW_KEYS = StatLine.ROW_KEYS
TODAY = date(2026, 12, 11)
INJURIES = ["OUT", "INJURY_RESERVE", "SUSPENSION", "DOUBTFUL", "QUESTIONABLE", "DAY_TO_DAY", "ACTIVE", "NORMAL"]
# ESPN's lineup slot ids a player of each primary position may carry (0-based; 12 BE, 13 IR, 14 nothing)
SLOTS = {1: [0, 5, 11, 12, 13], 2: [1, 5, 7, 8, 11, 12, 13], 3: [2, 6, 7, 8, 11, 12, 13],
         4: [3, 6, 9, 10, 11, 12, 13], 5: [4, 9, 10, 11, 12, 13, 14]}
COARSE = {1: "G", 2: "G", 3: "F", 4: "F-C", 5: "C"}


def calendar(rnd: random.Random) -> tuple[list[DatedWeek], date]:
    """24 weeks from Oct 20, week 17 two weeks long; most days a dozen or so teams."""
    start, weeks = date(2026, 10, 20), []
    at = start
    for n in range(1, 25):
        length = 14 if n == 17 else 7
        days = []
        for _ in range(length):
            k = 0 if rnd.random() < 0.04 else rnd.choice([4, 6, 8, 10, 12, 14, 16, 18, 20])
            days.append(frozenset(rnd.sample(NBA, k)))
        weeks.append(DatedWeek(start=at, week=SampleWeek(number=n, days=tuple(days))))
        at += timedelta(days=length)
    return weeks, at - timedelta(days=1)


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


class _Ids:
    """A model's id column: `in_` hands the wanted ids to `where`."""

    def in_(self, values):
        return set(values)


class _Query:
    def __init__(self, rows, key):
        self.rows, self.key = rows, key

    def where(self, wanted):
        return [row for row in self.rows if self.key(row) in wanted]


def league_of(kind: str, fmt: str, rnd: random.Random):
    """The room's league as the board reads it, or None for a room without one."""
    if kind == "none":
        return None
    nine = [{"key": k, "label": k.upper(), "higher_is_better": k != "tov", "is_rate": k.endswith("_pct")}
            for k in ("fg_pct", "ft_pct", "fg3m", "pts", "reb", "ast", "stl", "blk", "tov")]
    base = dict(
        id=3, provider="espn", provider_league_id="1", season=2027, name="Made-up League",
        scoring_type="points", category_win_mode=None, categories=[], point_weights=dict(DEFAULT_POINT_WEIGHTS),
        matchup_periods={},
        roster_slots={"PG": 1, "SG": 1, "SF": 1, "PF": 1, "C": 1, "G": 1, "F": 1, "UT": 3, "BE": 3, "IR": 1},
        position_limits={}, draft_settings={"pick_order": list(range(1, 11))},
        raw_settings={}, settings_synced_at=datetime(2026, 8, 24, 12, 0, 0),
    )
    if fmt == "points":
        # the league's own weights: a double-double scored, a stat no line carries, a zero
        base["point_weights"] = {"pts": 1.0, "reb": 1.2, "ast": 1.5, "stl": 3.0, "blk": 3.0, "tov": -1.0,
                                 "fg3m": 0.5, "dd": 2.0, "td": 5.0, "ejections": -3.0, "pf": 0.0}
    else:
        base["scoring_type"] = "roto" if fmt == "roto" else "categories"
        base["category_win_mode"] = None if fmt == "roto" else "each_category"
        base["categories"] = nine if kind != "eight" else [c for c in nine if c["key"] != "tov"]
    if kind == "espn":
        # two playoff rounds of two weeks each after 19 matchups, the weeks named for most of them
        base["matchup_periods"] = {"period_count": 19, "playoff_team_count": 4, "playoff_period_length": 2,
                                   "periods": {str(i): [i] for i in range(1, 17)} | {"17": [17], "18": [18],
                                                                                    "19": [19], "20": [20, 21]}}
        base["position_limits"] = {"C": 3, "PG": 4}
        base["roster_slots"] = {"PG": 1, "SG": 1, "SF": 1, "PF": 1, "C": 2, "G": 1, "F": 1, "UT": 2, "BE": 3, "IR": 1}
    elif kind == "yahoo":
        base["provider"] = "yahoo"
        base["matchup_periods"] = {"playoff_start_week": 21, "end_week": 23}
        base["roster_slots"] = {"PG": 1, "SG": 1, "G": 1, "SF": 1, "PF": 1, "F": 1, "C": 2, "UT": 2, "BE": 4, "IR": 2}
        base["position_limits"] = {"PG": 3, "SG": 3, "SF": 3, "PF": 3, "C": 3}
    elif kind == "tight":
        # one of each position: a seat is capped out a few picks in
        base["position_limits"] = {"PG": 1, "SG": 1, "SF": 1, "PF": 1, "C": 1}
    elif kind == "unsynced":
        base["roster_slots"] = {}
        base["draft_settings"] = {}
        base["settings_synced_at"] = None
    return SimpleNamespace(**base)


def room_case(seed: int, *, fmt: str, league: str, in_season: bool = False, live: bool = False,
              market: bool = True, schedule: bool = True, projection: str = "cv", picks: int = 0, my_slot=3,
              punts=(),
              rank_source: str = "cv", board_source: str = "espn", playoff_weight: float = 2.0,
              stateless=False, note: str = "", hook=None) -> dict:
    rnd = random.Random(seed)
    dated, last = calendar(rnd)
    if not schedule:
        dated = []
    ids = list(range(1001, 1001 + 330))
    projected = [p for p in ids if rnd.random() < 0.8]
    baseline_ids = [p for p in ids if rnd.random() < 0.85]
    team_of = {p: rnd.choice(NBA) for p in ids}
    primary_of = {p: rnd.randint(1, 5) for p in ids}

    # the preseason projection, and last season's rows behind some of it
    projections = []
    for p in projected:
        stats = line(rnd, round(rnd.uniform(8, 37), 2))
        gp = None if rnd.random() < 0.05 else (0 if rnd.random() < 0.03 else rnd.randint(30, 80))
        raw = {}
        if rnd.random() < 0.3:
            raw = {"dd_rate": round(rnd.uniform(0, 0.6), 3), "td_rate": round(rnd.uniform(0, 0.1), 3)}
        projections.append(stat_rec(p, stats, projected_gp=gp, raw=raw))
    baseline = []
    for p in baseline_ids:
        gp = rnd.randint(12, 82)
        totals = {k: round(v * gp, 1) for k, v in line(rnd, rnd.uniform(10, 36)).items()}
        season = "2024-25" if rnd.random() < 0.04 else "2025-26"
        rec = stat_rec(p, totals, team_id=team_of[p], fpts=round(rnd.uniform(5, 50) * gp, 1), season=season)
        baseline.append(scoring_pool._season_row(rec, gp))

    # where each player plays now: most where they did, a few traded, some with no profile
    current = {}
    for p in ids:
        r = rnd.random()
        if r < 0.08:
            continue
        current[p] = rnd.choice(NBA) if r < 0.14 else team_of[p]

    # ESPN's market snapshot: most of the pool, and a few rookies nothing values
    rookies = list(range(3001, 3013))
    for p in rookies:
        primary_of[p] = rnd.randint(1, 5)
        if rnd.random() < 0.8:
            current[p] = rnd.choice(NBA)
    market_recs = []
    if market:
        ranked = [p for p in ids if rnd.random() < 0.7] + rookies
        rnd.shuffle(ranked)
        roto = ranked[:]
        rnd.shuffle(roto)
        roto_rank = {p: i + 1 for i, p in enumerate(roto)}
        for i, p in enumerate(ranked):
            r = rnd.random()
            market_recs.append(SimpleNamespace(
                as_of_date=date(2026, 10, 31), player_id=p,
                overall_rank=None if r < 0.04 else i + 1,
                roto_rank=None if rnd.random() < 0.06 else roto_rank[p],
                adp=None if rnd.random() < 0.1 else round(max(1.0, i + 1 + rnd.uniform(-12, 12)), 2),
                auction_value=None if rnd.random() < 0.3 else float(rnd.randint(0, 70)),
                roto_auction_value=None if rnd.random() < 0.3 else float(rnd.randint(0, 70)),
                default_position_id=None if rnd.random() < 0.05 else primary_of[p],
                eligible_slot_ids=None if rnd.random() < 0.06 else list(SLOTS[primary_of[p]]),
                injury_status=rnd.choice(INJURIES) if rnd.random() < 0.12 else None,
            ))

    # this season so far
    season_rows = []
    for p in ids + [4001, 4002, 4003]:
        if rnd.random() < 0.15:
            continue
        gp = rnd.randint(0, 24)
        totals = {k: round(v * gp, 0 if k != "min" else 1) for k, v in line(rnd, rnd.uniform(6, 38)).items()}
        fpts = round(sum(w * totals.get(k, 0.0) for k, w in DEFAULT_POINT_WEIGHTS.items()), 1)
        team = current.get(p) or team_of.get(p) or rnd.choice(NBA)
        if gp >= 1:
            season_rows.append(scoring_pool._season_row(stat_rec(p, totals, team_id=team, fpts=fpts, season=SEASON), gp))

    # the morning's live projection, as the engine's state carries it
    snapshot, wire_live = None, None
    if live:
        players, rows = {}, []
        for p in ids + [4002, 4004]:
            if rnd.random() < 0.12:
                continue
            team = current.get(p) or team_of.get(p) or rnd.choice(NBA)
            if rnd.random() < 0.03:
                team = "XXX"   # a team the calendar doesn't carry
            kind = rnd.random()
            parts = {"games_played": rnd.randint(0, 24), "season_minutes": round(rnd.uniform(8, 36), 1),
                     "recent_minutes": round(rnd.uniform(8, 38), 1), "known": {}}
            if kind < 0.12:
                back = TODAY + timedelta(days=rnd.randint(2, 70))
                timeline = [[TODAY.isoformat(), (back - timedelta(days=1)).isoformat(), rnd.randint(1, 30), 0.0, 0.0, 1.0],
                            [back.isoformat(), last.isoformat(), rnd.randint(5, 50), round(rnd.uniform(0.6, 1), 3), 28.0, 1.0]]
                parts["known"] = {"return_date": back.isoformat()}
            elif kind < 0.16:
                timeline = [[TODAY.isoformat(), last.isoformat(), 55, 0.0, 0.0, 1.0]]
                parts["known"] = {"out_for_season": True}
            elif kind < 0.18:
                timeline = []
                parts = {}
            else:
                timeline = [[TODAY.isoformat(), last.isoformat(), rnd.randint(40, 62), round(rnd.uniform(0.7, 1), 3), 30.0, 1.05]]
            stats = line(rnd, round(rnd.uniform(6, 38), 2), digits=3)
            players[p] = live_projection.LivePlayer(
                player_id=p, name=f"Player {p}", espn_id=p + 50000, name_normalized=f"player {p}",
                team=team, line=StatLine.from_row(SimpleNamespace(**stats)), games=50.0,
                timeline=live_projection.parse_timeline(timeline), parts=parts)
            rows.append({"player_id": p, "team": team, "line": stats, "timeline": timeline, "parts": parts})
        as_of = TODAY - timedelta(days=rnd.choice([0, 0, 1]))
        snapshot = live_projection.LiveSnapshot(as_of=as_of, version="parity", players=players)
        wire_live = {"as_of": as_of.isoformat(), "version": "parity", "rows": rows}

    # today's injury report, and the stored daily boards beside an in-season board
    injuries = {p: rnd.choice(INJURIES[:6]) for p in ids + rookies if rnd.random() < 0.1}
    ranks = None
    if in_season and live:
        boards = {}
        for board in (BOARD_POINTS, BOARD_CATEGORIES):
            order = [p for p in ids + rookies if rnd.random() < 0.75]
            rnd.shuffle(order)
            boards[board] = draft_live.BoardRanks(
                moves={p: (rnd.randint(-9, 9), rnd.choice([None, rnd.randint(-30, 30)])) for p in order[:200]},
                espn_as_of=TODAY,
                espn={p: draft_live.EspnNow(rank=i + 1, value=float(rnd.randint(0, 60)),
                                            since=TODAY - timedelta(days=rnd.randint(0, 20)),
                                            since_first_stored=rnd.random() < 0.2) for i, p in enumerate(order)})
        ranks = draft_live.StoredRanks(as_of=TODAY, day=TODAY - timedelta(days=1), week=TODAY - timedelta(days=7),
                                       boards=boards)
    reads = _SeasonReads(first_day=TODAY, rows=season_rows, as_of=TODAY - timedelta(days=1), injuries=injuries,
                         calendar=tuple(dated), live=snapshot, ranks=ranks) if in_season else None

    # the room: a snake draft some picks in, two keepers spent before it started
    teams = 10
    session = BoardSession(playoff_weight=playoff_weight, rank_source=rank_source, board_source=board_source)
    room_picks, picked_ids, my_ids = _Picks(), frozenset(), frozenset()
    pool_ids = ids + rookies + [4001, 4002, 4005]
    if stateless:
        taken = rnd.sample(pool_ids, picks)
        picked_ids, my_ids = frozenset(taken), frozenset(taken[::teams])
    else:
        taken = rnd.sample(pool_ids, picks)
        seats: dict[int, set[int]] = {}
        mine, used, keepers = set(), [], []
        for k, p in enumerate(taken, start=1):
            rnd_no, at = divmod(k - 1, teams)
            seat = at + 1 if rnd_no % 2 == 0 else teams - at
            used.append(k)
            seats.setdefault(seat, set()).add(p)
            if seat == my_slot:
                mine.add(p)
        if picks:
            keepers = [teams * 5 + 2, teams * 6 + 4]
            used += keepers
            for k in keepers:
                seats.setdefault(rnd.randint(1, teams), set()).add(rnd.choice([p for p in pool_ids if p not in taken]))
        everyone = frozenset(p for players in seats.values() for p in players)
        room_picks = _Picks(session_picked=everyone, session_mine=frozenset(mine), used_picks=tuple(sorted(used)),
                            keeper_picks=tuple(sorted(keepers)),
                            seat_players={seat: frozenset(players) for seat, players in seats.items()})
        session = dataclasses.replace(session, session_id=7, my_slot=my_slot, rounds=13, league_size=teams,
                                      draft_type="snake", punts=tuple(punts))
        # one of my players named by the caller too, as the stateless board's query does
        my_ids = frozenset(list(mine)[:1])

    profiles = [SimpleNamespace(player_id=p, team_id=t) for p, t in current.items()]
    everyone_known = ids + rookies + [4001, 4002, 4003, 4004]     # 4005 is drafted and in no table
    names = [SimpleNamespace(id=p, name=f"Player {p}", position=COARSE.get(primary_of.get(p)) if p % 9 else None,
                             espn_id=p + 50000) for p in everyone_known]

    def season_reads(session_id, season, live_source="cv_live", *, snapshot=True):
        return reads if (snapshot or reads is None) else dataclasses.replace(reads, live=None)

    patches = {
        (dbs, "load_baseline_pool"): lambda walk_back=False: list(baseline),
        # whose projection the pool stands on: Court Vision's (a baseline row it doesn't project leaves
        # the pool), ESPN's (the two mix), or none at all (last season's lines alone)
        (DraftBoardService, "_latest_projections"): staticmethod(lambda season, source="espn": (
            (date(2026, 10, 15), list(projections)) if source == projection else (None, []))),
        (DraftBoardService, "_season_reads"): staticmethod(season_reads),
        (DraftBoardService, "_calendar_weeks"): staticmethod(lambda: tuple(dw.week for dw in dated)),
        (DraftBoardService, "_dated_calendar"): staticmethod(lambda: tuple(dated)),
        (DraftBoardService, "_read_picks"): staticmethod(lambda session_id: room_picks),
        (dbs, "DraftMarket"): SimpleNamespace(latest_for_season=lambda season: list(market_recs)),
        (dbs, "Player"): SimpleNamespace(select=lambda *a: _Query(names, lambda r: r.id), id=_Ids(), name=None,
                                         position=None, espn_id=None),
        (dbs, "PlayerProfile"): SimpleNamespace(select=lambda *a: _Query(profiles, lambda r: r.player_id),
                                                player=_Ids(), team=None),
        (live_projection, "carried"): lambda season, day: frozenset(snapshot.players) if snapshot else frozenset(),
        (dms, "Player"): SimpleNamespace(select=lambda *a: _Query(names, lambda r: r.id), id=_Ids(), name=None,
                                         position=None, espn_id=None),
    }
    scoring = resolve_scoring_for_room(league_of(league, fmt, rnd), "categories" if fmt != "points" else None)
    saved = {}
    for (owner, name), value in patches.items():
        saved[(owner, name)] = owner.__dict__[name] if isinstance(owner, type) else getattr(owner, name)
        setattr(owner, name, value)
    try:
        # the Python board
        inputs = DraftBoardService._fetch_inputs(my_ids, session.session_id)
        placed = DraftBoardService._with_geometry(session, inputs)
        expected = DraftBoardService._build_board(scoring, picked_ids, my_ids, inputs, placed)
        # the request the backend sends for the same facts
        facts = draft_board_engine.fetch_facts(my_ids, session.session_id)
        request = draft_board_engine.request_of(scoring, picked_ids, my_ids, facts,
                                                DraftBoardService._with_geometry(session, facts.picks))
        # what else is asked about the same room (the recap, the mock seats), on the same reads
        extra = hook(SimpleNamespace(rnd=rnd, scoring=scoring, pool_ids=pool_ids, market_recs=market_recs,
                                     teams=teams)) if hook else None
    finally:
        for (owner, name), value in saved.items():
            setattr(owner, name, value)
    assert request["season"] == SEASON
    if hook:
        return {"note": note, "live": wire_live if in_season else None, **extra}
    return {"note": note, "request": request, "live": wire_live if in_season else None,
            "expected": expected.model_dump(mode="json")}


# ---- the recap and the mock seats (step 5b) ---------------------------------------------------------


def pick_row(overall: int, teams: int, draft_type: str, player_id, *, my_slot=None, source="manual",
             slot="geometry", bid=None, name=None, espn_team_id=None) -> SimpleNamespace:
    """One recorded pick as `usr.draft_picks` holds it."""
    rnd_no, seat = pick_placement(overall, teams, draft_type)
    if slot != "geometry":
        seat = slot
    return SimpleNamespace(
        overall_pick=overall, round=rnd_no, slot=seat, by_me=seat is not None and seat == my_slot, source=source,
        player_id=player_id, espn_player_id=(player_id + 50000) if player_id is not None else 99000 + overall,
        espn_team_id=espn_team_id, player_name=name, bid=bid)


def read_as(rows) -> None:
    """Make the board's own read of the room's picks return `rows` (`DraftBoardService._read_picks`).
    Called inside `room_case`'s swapped reads, which put the real one back."""
    seats: dict[int, set[int]] = {}
    for row in rows:
        if row.player_id is not None and row.slot is not None:
            seats.setdefault(int(row.slot), set()).add(row.player_id)
    picks = _Picks(
        session_picked=frozenset(r.player_id for r in rows if r.player_id is not None),
        session_mine=frozenset(r.player_id for r in rows if r.player_id is not None and r.by_me),
        used_picks=tuple(sorted(r.overall_pick for r in rows)),
        keeper_picks=tuple(sorted(r.overall_pick for r in rows if r.source == "keeper")),
        seat_players={seat: frozenset(ids) for seat, ids in seats.items()})
    DraftBoardService._read_picks = staticmethod(lambda session_id: picks)


def context(scoring, *, teams: int, rounds: int, draft_type: str, my_slot, espn_league_id=None,
            status: str = "completed", punts=()):
    """The room as the recap's route hands it over (`api.deps.OwnedDraftSessionContext`)."""
    from api.deps import OwnedDraftSessionContext
    return OwnedDraftSessionContext(
        session_id=7, user_id=1, team_id=None, league_id=3 if scoring.league is not None else None,
        league=scoring.league, kind="manual", status=status, draft_type=draft_type,
        pick_order=tuple(range(1, teams + 1)), my_slot=my_slot, rounds=rounds, punts=tuple(punts),
        scoring_format=None, espn_league_id=espn_league_id)


def recap_case(seed: int, *, teams: int = 10, rounds: int = 13, made=None, draft_type: str = "snake", my_slot=3,
               espn_league_id=None, status: str = "completed", punts=(), note: str = "", **room) -> dict:
    """A drafted room read back: the picks made up, `DraftRecapService._build` over them."""

    def hook(ctx) -> dict:
        rnd = ctx.rnd
        count = teams * rounds if made is None else made
        drafted = rnd.sample(ctx.pool_ids, count)
        rows = []
        for overall, pid in enumerate(drafted, start=1):
            r = rnd.random()
            extra = {}
            if draft_type == "auction":
                # an auction's seat is the team that won the nomination; some rows carry no bid
                extra = {"slot": rnd.randint(1, teams), "bid": None if rnd.random() < 0.1 else float(rnd.randint(1, 80))}
            if r < 0.03:
                # a player who never resolved: named by the pick alone
                rows.append(pick_row(overall, teams, draft_type, None, my_slot=my_slot, name=f"Unresolved {overall}",
                                     **extra))
            elif r < 0.06:
                # a room that never learned whose pick this was
                rows.append(pick_row(overall, teams, draft_type, pid, my_slot=my_slot,
                                     **{**extra, "slot": None}))
            else:
                rows.append(pick_row(overall, teams, draft_type, pid, my_slot=my_slot, name=f"Pick {overall}",
                                     espn_team_id=None if rnd.random() < 0.5 else rnd.randint(1, teams), **extra))
        if my_slot is None and rows:
            # no seat confirmed: my picks are the ones marked mine
            for row in rows[::teams]:
                row.by_me = True
        rnd.shuffle(rows)       # the recap orders them itself
        read_as(rows)
        session = context(ctx.scoring, teams=teams, rounds=rounds, draft_type=draft_type, my_slot=my_slot,
                          espn_league_id=espn_league_id, status=status, punts=punts)
        picks = [RecapPick(overall_pick=r.overall_pick, round=r.round, slot=r.slot, by_me=r.by_me, source=r.source,
                           player_id=r.player_id, espn_player_id=r.espn_player_id, espn_team_id=r.espn_team_id,
                           player_name=r.player_name, bid=r.bid) for r in rows]
        expected = DraftRecapService._build(ctx.scoring, session, DraftBoardService._fetch_inputs(frozenset(), 7), picks)
        request = draft_recap_engine.request_of(ctx.scoring, session, draft_board_engine.fetch_facts(frozenset(), 7), picks)
        return {"request": request, "expected": expected.model_dump(mode="json")}

    return room_case(seed, picks=0, my_slot=my_slot, note=note, hook=hook, **room)


def mock_case(seed: int, *, teams: int = 10, rounds: int = 13, my_slot=3, runs=(("end", 0),), keepers: int = 0,
              sessions=(7,), note: str = "", **room) -> dict:
    """A mock room advanced: for each run `(until, picks already made)` and each room id, the picks
    `simulate` makes from that point, with the request the backend sends for the same advance."""

    def hook(ctx) -> dict:
        rnd, scoring = ctx.rnd, ctx.scoring
        total = teams * rounds
        kept = sorted(rnd.sample(range(teams + 1, total + 1), keepers))
        keeper_ids = rnd.sample(ctx.pool_ids, keepers)
        market = {rec.player_id: rec for rec in ctx.market_recs}
        limits = DraftBoardService._position_limits(scoring)
        cases = []
        for session_id in sessions:
            for until, already in runs:
                # the room so far: its keepers, and the first picks as some earlier advance made them
                rows = [pick_row(k, teams, "snake", pid, my_slot=my_slot, source="keeper")
                        for k, pid in zip(kept, keeper_ids)]
                free = [k for k in range(1, total + 1) if k not in kept][:already]
                others = [p for p in ctx.pool_ids if p not in keeper_ids]
                for k, pid in zip(free, rnd.sample(others, len(free))):
                    # one pick whose player never resolved holds a number and nobody's roster
                    rows.append(pick_row(k, teams, "snake", None if rnd.random() < 0.02 else pid, my_slot=my_slot,
                                         source="mock"))
                read_as(rows)
                drafted = frozenset(r.player_id for r in rows if r.player_id is not None)
                geometry = dms.MockGeometry(
                    session_id=session_id, league_size=teams, draft_type="snake", total_picks=total,
                    front=draft_front([r.overall_pick for r in rows], kept), my_slot=my_slot,
                    used=frozenset(r.overall_pick for r in rows), keeper_picks=frozenset(kept))
                seat_rosters = dms.DraftMockService._seat_rosters(rows)
                if market:
                    old = sent = dms.DraftMockService._market_pool(market, drafted, rank_type_for(scoring.is_categories))
                else:
                    old = dms.DraftMockService._value_pool(session_id, scoring, drafted)
                    sent = dms.MockPool(candidates=[], primary={}, coarse={}, fallback=True,
                                        facts=draft_board_engine.fetch_facts(frozenset(), session_id))
                plan = dms.MockPlan(session_id=session_id, scoring=scoring, limits=limits, geometry=geometry,
                                    seat_rosters=seat_rosters, drafted=drafted, pool=sent)

                def cap_check_for(roster, pool=old):
                    return DraftBoardService._cap_check(limits, roster, pool.primary, pool.coarse)

                result = dms.simulate(geometry, [c for c in old.candidates if c.player_id not in drafted],
                                      seat_rosters, cap_check_for, until)
                cases.append({
                    "until": until, "already": already,
                    "request": dms.request_of(plan, until),
                    "expected": {
                        "picks": [{"overall_pick": p.overall_pick, "player_id": p.candidate.player_id,
                                   "slot": p.slot, "by_me": p.by_me} for p in result.picks],
                        "stopped_at": result.stopped_at, "stopped_reason": result.stopped_reason,
                        "blocked_slot": result.blocked_slot, "by_value": old.fallback,
                    },
                })
        return {"cases": cases}

    return room_case(seed, picks=0, my_slot=my_slot, note=note, hook=hook, **room)


def write(name: str, case: dict) -> None:
    with gzip.open(OUT / f"{name}.json.gz", "wt") as f:
        json.dump(case, f, separators=(",", ":"), allow_nan=False)
    if "cases" in case:
        print(name, ", ".join(f"{len(c['expected']['picks'])} picks to {c['expected']['stopped_reason']}"
                              for c in case["cases"]))
        return
    board = case["expected"]
    if "seats" in board:
        print(name, len(board["data"]), "picks,", len(board["seats"]), "seats, graded by", board["meta"]["graded_by"],
              "on", board["meta"]["grade_basis"] + ",", board["meta"]["unscored"], "unscored")
        return
    print(name, len(board["data"]), "rows,", board["meta"]["pool_size"], "valued,",
          len(board["recommendations"]), "cards,", len(board["roster"]), "on my roster")


def boards() -> None:
    write("draft_points_preseason", room_case(
        51, fmt="points", league="espn", projection="espn", picks=47, my_slot=3,
        note="an ESPN points league with its own weights, caps and playoff weeks, on ESPN's projection over "
             "last season's lines; a room 47 picks in"))
    write("draft_categories_punts", room_case(
        52, fmt="categories", league="yahoo", picks=64, my_slot=8, punts=("tov", "ft_pct"),
        rank_source="espn", board_source="my_team", playoff_weight=3.0,
        note="a Yahoo 9-cat league, two categories punted, cards in ESPN's order, the my-team board"))
    write("draft_roto_blend", room_case(
        53, fmt="roto", league="eight", in_season=True, projection="espn", picks=38, my_slot=1, playoff_weight=1.0,
        board_source="cv", note="a roto league of eight categories held in season on the blend"))
    write("draft_points_live", room_case(
        54, fmt="points", league="none", in_season=True, live=True, picks=55, my_slot=10,
        note="a room with no league held in season on the live projection"))
    write("draft_categories_live", room_case(
        55, fmt="categories", league="espn", in_season=True, live=True, picks=71, my_slot=5, punts=("blk",),
        playoff_weight=4.0, note="an ESPN 9-cat league in season on the live projection, one punt"))
    write("draft_stateless", room_case(
        56, fmt="categories", league="unsynced", market=False, schedule=False, projection="none", picks=30,
        stateless=True, rank_source="espn",
        note="the stateless board for a league that never synced: no projection, no market, no calendar, no room"))
    write("draft_empty_room", room_case(
        57, fmt="points", league="none", picks=0, my_slot=None, board_source="cv",
        note="a room with no league and no pick made"))


def recaps() -> None:
    write("recap_points", recap_case(
        61, fmt="points", league="yahoo", projection="espn", my_slot=3,
        note="a finished Yahoo points draft, ten seats by thirteen rounds: graded on our board, ESPN's shown beside it"))
    write("recap_categories_espn", recap_case(
        62, fmt="categories", league="espn", my_slot=8, espn_league_id=424242, made=97, status="active",
        punts=("tov",), note="a 9-cat room following an ESPN draft, stopped at 97 picks: graded on ESPN's board"))
    write("recap_auction", recap_case(
        63, fmt="points", league="espn", draft_type="auction", my_slot=2, espn_league_id=424242, teams=8, rounds=12,
        note="an auction: nothing priced by slot, each pick against its bid"))
    write("recap_roto_live", recap_case(
        64, fmt="roto", league="eight", in_season=True, live=True, my_slot=None, teams=4, rounds=9,
        note="four seats of a roto league drafted in season on the live projection, no seat confirmed"))
    write("recap_no_market", recap_case(
        65, fmt="categories", league="yahoo", market=False, draft_type="auction", my_slot=1, teams=12, rounds=13,
        made=40, note="a Yahoo 9-cat auction with no market snapshot: nothing ESPN prices, graded on our value"))
    write("recap_empty", recap_case(
        66, fmt="points", league="none", my_slot=None, made=0, status="active", note="a room with no pick made"))


def mocks() -> None:
    write("mock_market", mock_case(
        71, fmt="points", league="espn", my_slot=3, keepers=2, sessions=(7, 8),
        runs=(("end", 0), ("my_turn", 0), ("my_turn", 3), ("my_turn", 44), ("end", 101)),
        note="an ESPN points room with caps and two keepers, two room ids: the market's queue to the end and "
             "turn by turn"))
    write("mock_caps", mock_case(
        72, fmt="categories", league="tight", my_slot=5, runs=(("end", 0), ("my_turn", 30), ("end", 58)),
        note="one of each position allowed: the seats run into their caps"))
    write("mock_exhausted", mock_case(
        73, fmt="points", league="none", my_slot=None, teams=12, rounds=40, runs=(("end", 0), ("end", 200)),
        note="more picks than the market ranks: the queue runs out"))
    write("mock_by_value", mock_case(
        74, fmt="categories", league="espn", market=False, my_slot=4, runs=(("end", 0), ("my_turn", 26)),
        note="no market snapshot: the seats draft by our own board"))
    write("mock_by_value_live", mock_case(
        75, fmt="points", league="espn", market=False, in_season=True, live=True, my_slot=9, keepers=1,
        runs=(("my_turn", 12),), note="no market snapshot, in season: our board on the live projection"))


if __name__ == "__main__":
    wanted = set(sys.argv[1:]) or {"board", "recap", "mock"}
    if "board" in wanted:
        boards()
    if "recap" in wanted:
        recaps()
    if "mock" in wanted:
        mocks()
