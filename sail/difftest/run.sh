#!/bin/sh
# Pillar-1a differential: pruned Nova Sail emulator vs ORIGINAL upstream
# sail-riscv @63268e3e emulator (unrefactored), same Nova config, same ELFs.
# Usage: run.sh <upstream_sim> <pruned_sim> <config> <elf_dir> <out_dir>
set -u
UP=$1; PR=$2; CFG=$3; ELFS=$4; OUT=$5
mkdir -p "$OUT"
pass=0; fail=0
for elf in "$ELFS"/*.elf; do
  name=$(basename "$elf" .elf)
  for side in up pr; do
    if [ $side = up ]; then sim=$UP; else sim=$PR; fi
    timeout 120 "$sim" --config "$CFG" --inst-limit 500000 \
      --trace-output "$OUT/$name.$side.trace" \
      --trace-instr --trace-arch-regs --trace-csr --trace-mem --trace-exception \
      "$elf" > "$OUT/$name.$side.stdout" 2>&1
    echo $? > "$OUT/$name.$side.exit"
  done
  if cmp -s "$OUT/$name.up.trace" "$OUT/$name.pr.trace" && cmp -s "$OUT/$name.up.exit" "$OUT/$name.pr.exit" && grep -q SUCCESS "$OUT/$name.up.stdout" && grep -q SUCCESS "$OUT/$name.pr.stdout"; then
    echo "PASS $name $(wc -l < "$OUT/$name.up.trace") trace-lines"
    pass=$((pass+1))
  else
    echo "FAIL $name up_exit=$(cat $OUT/$name.up.exit) pr_exit=$(cat $OUT/$name.pr.exit)"
    diff "$OUT/$name.up.trace" "$OUT/$name.pr.trace" | head -20
    fail=$((fail+1))
  fi
done
echo "TOTAL pass=$pass fail=$fail"
[ $fail -eq 0 ]
