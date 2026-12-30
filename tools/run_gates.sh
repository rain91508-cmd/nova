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
#   ste100 check  tools/check_ste100.py — mechanical STE100 rules
#                 over the migrated frontend, Rename, Dispatch, ICache, L1DCache, PL2 and MMU specs, coined terms
#                 allowed by the project dictionary. Scope widens
#                 as spec sets migrate; the older block set is not
#                 yet clean under it.
#
# Not run here (CI tiers, named so a green run here is not mistaken
# for them): cargo test, the Ratchet driver check, and Sail regen
# byte-identity. Gates passing never proves issue coverage.
set -eu
cd "$(dirname "$0")/.."
python3 tools/record_index.py
python3 tools/lint-generated.py
ste100_out=$(python3 tools/check_ste100.py --dictionary docs/spec/PROJECT_DICTIONARY.md --check-refs docs/spec/block/Frontend_Block_Spec.md docs/spec/block/TraceCache_Block_Spec.md docs/spec/block/Decode_Block_Spec.md docs/spec/block/Rename_Block_Spec.md docs/spec/block/Dispatch_Block_Spec.md docs/spec/block/BACv2_Block_Spec.md docs/spec/block/FTQ_Block_Spec.md docs/spec/block/BPredUnitv2_Block_Spec.md docs/spec/block/BTBv2_SubBlock_Spec.md docs/spec/block/CPredv2_SubBlock_Spec.md docs/spec/block/TAGEv2_SubBlock_Spec.md docs/spec/block/RAS_SubBlock_Spec.md docs/spec/block/IndirectPred_SubBlock_Spec.md docs/spec/block/Fetch_Block_Spec.md docs/spec/block/ICache_Block_Spec.md docs/spec/block/L1DCache_Block_Spec.md docs/spec/block/PL2_Block_Spec.md docs/spec/block/MMU_Block_Spec.md) || { printf "%s\n" "$ste100_out" | grep -v ": warning:"; exit 1; }
echo "run_gates: record gate + generated lint + ste100 passed"
