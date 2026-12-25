#!/usr/bin/env bash
# Builds the Wasm module and its bindings and copies them into the web app (the frontend repo):
#   public/wasm/cv_terminal_bg.<hash>.wasm    the module, named by its content so a cache never mixes builds
#   src/lib/cv-terminal/cv_terminal.{js,d.ts} wasm-bindgen's bindings, bundled with the app
#   src/lib/cv-terminal/wasm.ts               where the module is served
#   src/lib/cv-terminal/reference.json        its commands as data, for the Developer desk's CLI docs
#
#   ./build-web.sh [path/to/frontend]          (default: ../../frontend, the repos side by side)
#   ./build-web.sh --check [path/to/frontend]  builds, writes nothing, and says whether the app's
#                                              copy is exactly this commit's build
#
# The app's copy names the commit it was built from (CV_TERMINAL_SOURCE in wasm.ts), and the build
# is the same on any machine (the versions below are pinned, paths are taken out of it), so anyone can
# check that the module the app ships is the reviewed source: check out that commit and run --check.
# The frontend's "Terminal module" workflow does so for every change to its copy.
# The shell's own rules, writes asking `Send to ESPN? [y/N]` before any send among them, are tested
# here (cargo test); the app only answers the shell's calls.
#
# Needs: rustup, which gets the Rust that rust-toolchain.toml pins; and
# cargo install --locked wasm-bindgen-cli --version 0.2.130 (the same version Cargo.toml pins).
set -euo pipefail

check=
if [ "${1:-}" = "--check" ]; then
  check=1
  shift
fi
here=$(cd "$(dirname "$0")" && pwd)
web=$(cd "${1:-$here/../../frontend}" && pwd)
# rustup reads rust-toolchain.toml from where it is run, not from beside the manifest.
cd "$here"

# The commit the module is built from. Uncommitted changes under terminal/ have none: they build
# only for a local try (CV_TERMINAL_DIRTY=1), and say so.
src=$(git -C "$here" rev-parse --short=12 HEAD 2>/dev/null || echo unknown)
if [ -n "$(git -C "$here" status --porcelain -- . 2>/dev/null)" ]; then
  if [ "${CV_TERMINAL_DIRTY:-}" != 1 ]; then
    echo "terminal/ has uncommitted changes: commit them first (or CV_TERMINAL_DIRTY=1 for a local try)" >&2
    exit 1
  fi
  src="$src+dirty"
fi
want=$(sed -n 's/^channel = "\(.*\)"/\1/p' "$here/rust-toolchain.toml")
have=$(rustc --version 2>/dev/null | awk '{print $2}' || true)
if [ "$have" != "$want" ]; then
  echo "Rust $want is needed (found ${have:-none}): install rustup, and leave RUSTUP_TOOLCHAIN unset" >&2
  exit 1
fi
want=$(sed -n 's/^wasm-bindgen = "=\(.*\)"/\1/p' "$here/Cargo.toml")
have=$(wasm-bindgen --version 2>/dev/null | awk '{print $2}' || true)
if [ "$have" != "$want" ]; then
  echo "wasm-bindgen-cli $want is needed (found ${have:-none}): cargo install --locked wasm-bindgen-cli --version $want" >&2
  exit 1
fi

# Where the crates sit on this machine stays out of the module (panic messages carry file paths).
cargo_home=${CARGO_HOME:-$HOME/.cargo}
# The encoded form keeps each flag whole when a path holds a space (RUSTFLAGS splits on them).
sep=$(printf '\037')
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$cargo_home=/cargo$sep--remap-path-prefix=$here=/terminal" \
  cargo build --manifest-path "$here/Cargo.toml" --profile wasm --target wasm32-unknown-unknown --locked
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
wasm-bindgen --target web --remove-name-section --remove-producers-section --out-dir "$out" \
  "$here/target/wasm32-unknown-unknown/wasm/cv_terminal.wasm"

if command -v sha256sum >/dev/null; then sum=sha256sum; else sum="shasum -a 256"; fi
hash=$($sum "$out/cv_terminal_bg.wasm" | cut -c1-12)
module="cv_terminal_bg.$hash.wasm"

# Everything the app gets is made and checked here first; nothing in the app changes until then.
# The bindings' fallback path points beside them, where a bundler would look for the module and
# not find it: it points at the served copy instead (the app passes that path anyway).
sed "s|new URL('cv_terminal_bg.wasm', import.meta.url)|'/wasm/$module'|" \
  "$out/cv_terminal.js" > "$out/web.js"
grep -q "import.meta.url" "$out/web.js" && { echo "the bindings still name a file beside them" >&2; exit 1; }
grep -q "/wasm/$module" "$out/web.js" || { echo "the bindings don't name /wasm/$module" >&2; exit 1; }
cat > "$out/wasm.ts" <<TS
// Written by features/terminal/build-web.sh: where the Wasm module this build of the bindings
// goes with is served. Named by its content, so a new build never meets an old module.
export const CV_TERMINAL_WASM = "/wasm/$module";
// The commit of court-vision/features it was built from: \`build-web.sh --check\` there says
// whether this copy is exactly that commit's build.
export const CV_TERMINAL_SOURCE = "court-vision/features@$src";
TS

cargo run --quiet --manifest-path "$here/Cargo.toml" --locked --example reference > "$out/reference.json"

if [ -n "$check" ]; then
  same() { cmp -s "$1" "$2" || { echo "differs: $2" >&2; return 1; }; }
  ok=1
  same "$out/cv_terminal_bg.wasm" "$web/public/wasm/$module" || ok=
  same "$out/web.js" "$web/src/lib/cv-terminal/cv_terminal.js" || ok=
  same "$out/cv_terminal.d.ts" "$web/src/lib/cv-terminal/cv_terminal.d.ts" || ok=
  same "$out/wasm.ts" "$web/src/lib/cv-terminal/wasm.ts" || ok=
  same "$out/reference.json" "$web/src/lib/cv-terminal/reference.json" || ok=
  if [ -z "$ok" ]; then
    echo "the app's copy is not this commit's build ($src)" >&2
    exit 1
  fi
  echo "the app's copy is this commit's build: $module from $src"
  exit 0
fi

# One writer at a time into an app checkout.
mkdir -p "$web/public/wasm" "$web/src/lib/cv-terminal"
lock="$web/src/lib/cv-terminal/.build-web.lock"
mkdir "$lock" 2>/dev/null || { echo "another build-web.sh is writing into $web (or one died: remove $lock)" >&2; exit 1; }
trap 'rm -rf "$out"; rmdir "$lock" 2>/dev/null || true' EXIT

# Each file lands whole (copied beside its place, then renamed over it). The new module goes in
# first and the old ones leave last, so the loader never names a module that isn't there.
put() { cp "$1" "$2.tmp" && mv -f "$2.tmp" "$2"; }
put "$out/cv_terminal_bg.wasm" "$web/public/wasm/$module"
put "$out/web.js" "$web/src/lib/cv-terminal/cv_terminal.js"
put "$out/cv_terminal.d.ts" "$web/src/lib/cv-terminal/cv_terminal.d.ts"
put "$out/wasm.ts" "$web/src/lib/cv-terminal/wasm.ts"
put "$out/reference.json" "$web/src/lib/cv-terminal/reference.json"
for old in "$web"/public/wasm/cv_terminal_bg.*.wasm; do
  [ "$old" = "$web/public/wasm/$module" ] || rm -f "$old"
done
echo "$module: $(wc -c < "$out/cv_terminal_bg.wasm") bytes"
