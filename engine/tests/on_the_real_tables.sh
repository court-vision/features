#!/usr/bin/env bash
# The engine's reads (tests/postgres.rs) on the tables that the backend's migrations make. The data platform's script fills
# them with one of the made-up seasons here and stores a morning in them, as the morning's run does: by asking an engine.
#
#   DATABASE_URL=<an empty database on this machine, as its owner> \
#       engine/tests/on_the_real_tables.sh <a checkout of the backend> <a checkout of the data platform, in its Python>
set -euo pipefail

backend=$(cd "$1" && pwd) data_platform=$(cd "$2" && pwd)
cd "$(dirname "$0")/../.."
export FEATURES_TOKEN=local PORT=${PORT:-8080}

"$backend/migrations/make_database.sh" "$DATABASE_URL"

cargo build --locked --manifest-path optimizer/Cargo.toml        # not --release: twice as fast to build, and one morning is little work
"${CARGO_TARGET_DIR:-optimizer/target}/debug/optimizer" &
trap 'kill $!' EXIT
curl -fsS --retry 30 --retry-connrefused --retry-delay 1 -o /dev/null "http://localhost:$PORT/health"

(cd "$data_platform" && FEATURES_SERVER_ENDPOINT=http://localhost:$PORT \
    python scripts/engine_db_check.py "$OLDPWD/engine/tests/corpus")

ENGINE_TEST_DATABASE_URL=$DATABASE_URL \
    cargo test --locked --manifest-path engine/Cargo.toml --test postgres -- --ignored
