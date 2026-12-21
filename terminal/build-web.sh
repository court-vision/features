#!/usr/bin/env bash
# Builds the Wasm module and its bindings and copies them into the web app (the frontend repo):
#   public/wasm/cv_terminal_bg.<hash>.wasm    the module, named by its content so a cache never mixes builds
#   src/lib/cv-terminal/cv_terminal.{js,d.ts} wasm-bindgen's bindings, bundled with the app
#   src/lib/cv-terminal/wasm.ts               where the module is served
#
#   ./build-web.sh [path/to/frontend]          (default: ../../frontend, the repos side by side)
#
# Needs: rustup target add wasm32-unknown-unknown; cargo install wasm-bindgen-cli --version 0.2.130
# (the same version Cargo.toml pins). Uses wasm-opt when it is installed; the build works without it.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
web=$(cd "${1:-$here/../../frontend}" && pwd)
want=$(sed -n 's/^wasm-bindgen = "=\(.*\)"/\1/p' "$here/Cargo.toml")
have=$(wasm-bindgen --version 2>/dev/null | awk '{print $2}' || true)
if [ "$have" != "$want" ]; then
  echo "wasm-bindgen-cli $want is needed (found ${have:-none}): cargo install wasm-bindgen-cli --version $want" >&2
  exit 1
fi

cargo build --manifest-path "$here/Cargo.toml" --profile wasm --target wasm32-unknown-unknown --locked
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
wasm-bindgen --target web --remove-name-section --remove-producers-section --out-dir "$out" \
  "$here/target/wasm32-unknown-unknown/wasm/cv_terminal.wasm"
if command -v wasm-opt >/dev/null; then
  wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
    "$out/cv_terminal_bg.wasm" -o "$out/cv_terminal_bg.wasm"
fi

if command -v sha256sum >/dev/null; then sum=sha256sum; else sum="shasum -a 256"; fi
hash=$($sum "$out/cv_terminal_bg.wasm" | cut -c1-12)
mkdir -p "$web/public/wasm" "$web/src/lib/cv-terminal"
rm -f "$web"/public/wasm/cv_terminal_bg.*.wasm
cp "$out/cv_terminal_bg.wasm" "$web/public/wasm/cv_terminal_bg.$hash.wasm"
# The bindings' fallback path points beside them, where a bundler would look for the module and
# not find it: it points at the served copy instead (the app passes that path anyway).
sed "s|new URL('cv_terminal_bg.wasm', import.meta.url)|'/wasm/cv_terminal_bg.$hash.wasm'|" \
  "$out/cv_terminal.js" > "$web/src/lib/cv-terminal/cv_terminal.js"
grep -q "import.meta.url" "$web/src/lib/cv-terminal/cv_terminal.js" && { echo "the bindings still name a file beside them" >&2; exit 1; }
cp "$out/cv_terminal.d.ts" "$web/src/lib/cv-terminal/"
cat > "$web/src/lib/cv-terminal/wasm.ts" <<TS
// Written by features/terminal/build-web.sh: where the Wasm module this build of the bindings
// goes with is served. Named by its content, so a new build never meets an old module.
export const CV_TERMINAL_WASM = "/wasm/cv_terminal_bg.$hash.wasm";
TS
echo "cv_terminal_bg.$hash.wasm: $(wc -c < "$out/cv_terminal_bg.wasm") bytes"
