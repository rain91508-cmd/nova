#!/bin/sh
# Gate suite entry (fast, local). Run after every landing batch:
#
#     tools/run_gates.sh
#
# Gates run here:
#   record gate   tools/record_index.py — regenerates
#                 docs/records/INDEX.md; fails on an in-scope record
#                 (landing/review/consolidation/audit/adjudication)
#                 without frontmatter.
#   generated lint tools/lint-generated.py — lexical lint of the
#                 Sail-generated Rust and its hand-written seam.
#
# Not run here (CI tiers, named so a green run here is not mistaken
# for them): cargo test, the Ratchet driver check, and Sail regen
# byte-identity. Gates passing never proves issue coverage.
set -eu
cd "$(dirname "$0")/.."
python3 tools/record_index.py
python3 tools/lint-generated.py
echo "run_gates: record gate + generated lint passed"
