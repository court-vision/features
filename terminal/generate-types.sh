#!/usr/bin/env bash
# Writes the messages this crate reads and sends, src/generated/, with typestry's generator
# (https://github.com/court-vision/typestry):
#   api.rs     the routes of the backend's API that the shell and cv call, and what is in them
#   live.rs    what the live wire streams, as the data platform says it
#
#   ./generate-types.sh                from the backend's checkout beside this repo, as its code is
#                                      now. BACKEND=<path> when it is somewhere else
#   ./generate-types.sh --published    from the newest that the backend's main has put in typestry
#
# The first is for a pull request that uses something its backend's adds. TYPESTRY=<path> is a
# checkout of typestry; without one its main is downloaded.
set -euo pipefail
cd "$(dirname "$0")"

# Each route by its name in the backend. A route that isn't here can't be called: the calls take
# their addresses from api.rs too.
routes=(
  claim_login create_conversation delete_terminal_plan get_game get_game_plays get_games_on_date
  get_player_stats_by_query get_team_live_game get_team_schedule get_teams get_teams_overview
  get_terminal_free_agents get_terminal_games get_terminal_log get_terminal_macro
  get_terminal_matchup get_terminal_news get_terminal_pickups get_terminal_public_games
  get_terminal_public_news get_terminal_roster get_terminal_today get_terminal_week
  get_terminal_whereis log_out post_terminal_plan post_terminal_send search_players send_turn
  start_login whoami
)

backend=${BACKEND:-../../backend}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

typestry=${TYPESTRY:-}
if [ -z "$typestry" ]; then
  typestry=$work/typestry
  mkdir "$typestry"
  curl -fsSL --retry 3 https://github.com/court-vision/typestry/archive/refs/heads/main.tar.gz |
    tar -xz --strip-components 1 -C "$typestry"
fi

case "${1:-}" in
  --published)
    # By its commit: asked for by the branch's name, GitHub may answer with what it held five minutes ago
    commit=$(git ls-remote https://github.com/court-vision/typestry refs/heads/backend-api/main | cut -f1)
    curl -fsSL --retry 3 "https://raw.githubusercontent.com/court-vision/typestry/$commit/schemas/backend-api.json" -o "$work/api.json"
    ;;
  "")
    if [ ! -f "$backend/scripts/export_openapi.py" ]; then
      echo "No backend checkout at $backend. Set BACKEND to its path, or use --published." >&2
      exit 1
    fi
    python=$backend/.venv/bin/python
    [ -x "$python" ] || python=python3
    "$python" "$backend/scripts/export_openapi.py" > "$work/api.json"
    ;;
  *)
    echo "usage: ./generate-types.sh [--published]" >&2
    exit 2
    ;;
esac

types() { PYTHONPATH=$typestry TYPESTRY_HOME=$typestry python3 -m gen types "$@"; }
types "$work/api.json" --service backend-api --only "${routes[@]}" --to src/generated/api.rs
types "$typestry/schemas/data-platform.json" --service data-platform --only PlaysChange LiveSheet \
  --to src/generated/live.rs
