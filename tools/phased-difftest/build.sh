#!/bin/sh
# Build the pillar-1b execute-only driver against a generated model from
# the ORIGINAL upstream sail-riscv tree (unrefactored).
#
# Required environment:
#   SAIL_SRC             upstream sail-riscv source tree
#   SAIL_BUILD           its build directory (generated sail_riscv_model.h,
#                        c_emulator/libriscv_model.a, softfloat, runtime)
#   SAIL_RUNTIME_INCLUDE Sail runtime include dir (contains sail.h)
# Usage: build.sh [output-binary]   (default: ./drive next to this script)
set -eu
: "${SAIL_SRC:?set SAIL_SRC to the upstream sail-riscv tree}"
: "${SAIL_BUILD:?set SAIL_BUILD to its build directory}"
: "${SAIL_RUNTIME_INCLUDE:?set SAIL_RUNTIME_INCLUDE to the Sail runtime include dir}"
HERE=$(dirname "$0")
OUT=${1:-"$HERE/drive"}
CXX=${CXX:-c++}
"$CXX" -O2 -std=gnu++20 \
  -I"$SAIL_SRC/c_emulator" \
  -I"$SAIL_BUILD" \
  -I"$SAIL_BUILD/c_emulator" \
  -I"$SAIL_RUNTIME_INCLUDE" \
  "$HERE/drive.cpp" \
  "$SAIL_BUILD/c_emulator/libriscv_model.a" \
  "$SAIL_BUILD/dependencies/softfloat/libsoftfloat.a" \
  "$SAIL_BUILD/sail_runtime/libsail_runtime.a" \
  -lgmp -o "$OUT"
echo "built $OUT"
