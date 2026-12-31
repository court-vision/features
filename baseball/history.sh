#!/usr/bin/env bash
# The past seasons out of the database, as the files the fit reads (src/bin/fit.rs):
#
#   ./history.sh <database url> <folder>
#
# The seasons are there once data-platform's mlb-facts has been run for each (`?seasons=2019`). A fourth file isn't in the
# database: preseason.jsonl.gz, what ESPN projected of everybody before 2019, 2021, 2022 and 2023, one
# {"season", "player_id", "line"} a row. Those are the only years it still says it of.
set -euo pipefail
url=$1 folder=$2
mkdir -p "$folder"

save() {
    psql "$url" -v ON_ERROR_STOP=1 -qAtc "SELECT row_to_json(r) FROM ($2) r" | gzip -9 >"$folder/$1.jsonl.gz"
}

save games "SELECT id, season, day, starts_at, home_team, away_team, status FROM mlb.games ORDER BY id"
save player_games "SELECT player_id, game_id, team, line FROM mlb.player_games ORDER BY game_id, player_id"
save players "SELECT id, position, eligible_slots FROM mlb.players ORDER BY id"
