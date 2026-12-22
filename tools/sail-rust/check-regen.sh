#!/bin/sh
# Byte-identity gate: regenerate to a temp file and diff against the
# checked-in generated Rust. Same env discovery as regen.sh.
set -eu
REPO=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
OUT="$TMP/phased.rs" "$REPO/tools/sail-rust/regen.sh"
if cmp -s "$TMP/phased.rs" "$REPO/src/isa/gen/phased.rs"; then
  echo "regen byte-identical: src/isa/gen/phased.rs"
else
  echo "regen differs from src/isa/gen/phased.rs" >&2
  diff -u "$REPO/src/isa/gen/phased.rs" "$TMP/phased.rs" | head -n 100 >&2 || true
  exit 1
fi
