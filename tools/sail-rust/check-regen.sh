#!/bin/sh
# Byte-identity gate: regenerate to a temp file and diff against the
# checked-in generated Rust. One command from a clean tree:
#
#   tools/sail-rust/check-regen.sh
#
# Exit: 0 byte-identical, 1 differs (diff head shown), 2 missing
# tool (env var to set is named). Writes nothing into the tree
# except the gitignored z3 memo cache and plugin _build/.
#
# Env discovery (all optional, generic paths only):
#   SAIL               sail binary   (default: sail from PATH)
#   DUNE               dune binary   (default: dune from PATH;
#                      must be the opam switch providing Libsail,
#                      so in practice PATH points at that switch)
#   SAIL_MEMO_Z3_PATH  z3 memo cache (default:
#                      <repo>/sail/model/sail_smt_cache, gitignored;
#                      point at a warm cache to speed repeat runs)
#   z3 must be on PATH for Sail typechecking.
# Versions measured: Sail 0.20.3, dune 3.25.0, z3 4.14.1.
#
# Cost: minutes, not seconds. Measured 2026-12-22 on the P4-lite
# tree from a fresh clone (cold memo cache, host shared with
# parallel regen/build jobs): 13m18s wall, byte-identical. Warm
# cache and an idle host are substantially cheaper (prior gate
# reports ~5min); budget accordingly and run this in CI/nightly or
# pre-merge, not per-commit. tools/lint-generated.py (~1.5s) is
# the cheap every-run gate.
set -eu
REPO=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
SAIL=${SAIL:-sail}
DUNE=${DUNE:-dune}
missing=0
for tool in "$SAIL" "$DUNE" z3; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "check-regen: '$tool' not found" >&2
    missing=1
  fi
done
if [ "$missing" -ne 0 ]; then
  echo "check-regen: set SAIL/DUNE to the opam-switch binaries" >&2
  echo "  (switch providing Libsail) and put z3 on PATH; see" >&2
  echo "  tools/sail-rust/README.md 'Regenerate / gate'." >&2
  exit 2
fi
START=$(date +%s)
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
OUT="$TMP/phased.rs" SAIL="$SAIL" DUNE="$DUNE" \
  "$REPO/tools/sail-rust/regen.sh"
ELAPSED=$(( $(date +%s) - START ))
if cmp -s "$TMP/phased.rs" "$REPO/src/isa/gen/phased.rs"; then
  echo "regen byte-identical: src/isa/gen/phased.rs (${ELAPSED}s)"
else
  echo "regen differs from src/isa/gen/phased.rs (${ELAPSED}s)" >&2
  diff -u "$REPO/src/isa/gen/phased.rs" "$TMP/phased.rs" \
    | head -n 100 >&2 || true
  echo "check-regen: FAIL (run tools/sail-rust/regen.sh to update," >&2
  echo "  then review the diff and tools/lint-generated.py)" >&2
  exit 1
fi
