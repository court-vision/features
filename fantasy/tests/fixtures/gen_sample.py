"""Write the terminal's reads a week to read: the Week desk's sample week, as the backend sends one.

Run from fantasy/ with the backend's venv:

    BACKEND=/path/to/backend /path/to/backend/.venv/bin/python tests/fixtures/gen_sample.py

`services.sample_week` is a made-up week, but real players, slots, schedules and scores under way on
its Tuesday night, so a test can say what the terminal should print of it. Writes sample_week.json.gz:
the week, the desk's own facts, the free agents, the night's games and the pickups of a team that has
protected Walker Kessler and scheduled Scotty Pippen Jr. for Thursday in Keegan Murray's place.
"""

import gzip
import json
import os
import sys
from pathlib import Path

BACKEND = Path(os.environ.get("BACKEND", Path(__file__).resolve().parents[4] / "backend")).resolve()
sys.path.insert(0, str(BACKEND))
for _key, _value in (("DATABASE_URL", "postgresql://parity@localhost/parity"), ("CLERK_JWKS_URL", "https://x.invalid"),
                     ("CLERK_SECRET_KEY", "sk_parity"), ("PIPELINE_API_TOKEN", "parity")):
    os.environ.setdefault(_key, _value)

from schemas.sample_week import SentPickup, SentProtect  # noqa: E402
from schemas.week_desk import WeekDeskBase  # noqa: E402
from services.sample_week import desk, week as sample  # noqa: E402

OUT = Path(__file__).parent


def games() -> list[dict]:
    """Tuesday's games, scored as the sample's box scores have them."""
    out = []
    for away, home, tip in sample.DATA["slate"][sample.TODAY]:
        status, period, clock = {"HOU": ("in_progress", 3, "PT04M12.00S"), "TOR": ("final", 4, "PT00M00.00S")}.get(
            away, ("scheduled", None, None))
        played = status != "scheduled"
        out.append({"game_id": f"{away}{home}", "game_date": sample.DATES[sample.TODAY].isoformat(), "home_team": home,
                    "away_team": away, "home_score": 88 if played else None, "away_score": 91 if played else None,
                    "status": status, "period": period, "game_clock": clock, "start_time_et": tip})
    return out


def main() -> None:
    ids = {p["name"]: p["id"] for p in [*sample.after([]).roster, *sample.DATA["free_agents"]]}
    state = sample.after([
        SentProtect(do="protect", player=ids["Walker Kessler"]),
        SentPickup(do="pickup", add=ids["Scotty Pippen Jr."], drop=ids["Keegan Murray"], day=3),
    ])
    week, pool = desk._week(state), desk._pool(state, None)
    body = {"week": week.body, "desk": desk._facts(state, week, WeekDeskBase(), pool), "pool": pool, "games": games(),
            "pickups": [p.model_dump(mode="json") for p in state.pickups]}
    with gzip.GzipFile(OUT / "sample_week.json.gz", "wb", mtime=0) as f:
        f.write(json.dumps(body, separators=(",", ":"), sort_keys=True).encode())


if __name__ == "__main__":
    main()
