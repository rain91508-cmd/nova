---
kind: landing
date: 2026-12-31
topic: dcache-structural-fidelity
queue-id: B3
blocks: [PL2, L1DCache]
supersedes: []
---

# DCache structural fidelity landing

Baseline 6c1d5f9 (identity and order completion committed
locally, no push). This landing is uncommitted, no push.
Block-level tests only. Core-level tests do not run in this
landing.

## L1D RAM structure

Each load lane has a distinct tag replica. The maintenance
replica is distinct storage. Each replica has two RAM banks.
The low set bit selects the bank. The other set bits select
the row. One row holds all tags of a set. The valid bits stay
in shared registers. The data array is Assoc by
SectorsPerLine sector banks. A masked sector write serves the
drain merge. The staged fill is an explicit slot. It carries
a written-sector mask. Publication writes the tag to all
replicas, writes each sector to its bank, and sets the valid
bit last. The valid bit sets only for a complete sector mask.
A per-cycle port ledger claims lane and maintenance tag
banks, microtag lanes, and data sector reads and writes.
Probe state reports the activity. The design does not read
the probe state. One new parameter carries the tag row count.
Construction refuses a row count that does not match the set
count.

Stopped part: the maintenance replica does not defer a
second same-bank operation in one cycle. The ledger counts
the conflict. Serialization behind one maintenance port
moves lookup decisions across cycles. That change breaks the
C2 and C3 schedule. It needs a scheduler slice and a ruling.
The same limit holds for a fill write against a same-cycle
read claim. Staged precedence stays. A partial-sector fill
slot is gated by the mask, but no port produces one today.

## PL2 scheduler structure

The predictor index uses the spec mapping slices. The
cluster, bank, and subbank bits select the predictor RAM.
Only the remaining bits fold into the row. Training and
lookup share one index function. The grant ledger arrays
nest by cluster, bank, and subbank coordinates. The array
sizes come from the geometry parameters. Small and large
geometries instantiate. Load-return arbitration covers all
clusters plus the NC source with rotating priority.

Drain, keep, and maintenance claim the cluster service port
through the same ledger as demand, service, and install.
Fresh-line, snoop capture, and warm-shutdown scan claim the
RAM ports they use. Contention defers the operation exactly
once through the held and aging paths. No uncontested
common-case deferral is added. A hint that waits for its own
acquisition holds no service port. It arbitrates once at
settle. Scheduler decisions read explicit transaction phases.

Stopped part: READY and REPLAY are not stored phases. READY
folds into SELECT. REPLAY is a new SELECT of the same entry.
Stored phases need a transaction-engine change. Warm
shutdown claims tag and data RAMs, not a service port. The
fresh overlay beyond consumed sectors stays forwarding.

## Aging, fill deferral, and 1RW

Aged maintenance claims its tag bank at rank 2 without a
data-sector gate. It claims data sectors and the write
service port in the same step when they are free. An aged
load lane or keep pre-claims its tag bank before intake.
The drain has an aging counter. It saturates and resets
when the channel empties. An aged granted fill installs in
that cycle. Aged fills run in age order. Aged service and
A/D reserve tag, data, and service port together. The
reservation spends exactly once. Equal-rank aged order is
maintenance, fill, drain, lane or keep, service, then A/D.
That order is a judgment call.

An independent L1D hit read defers against a same-cycle
refill write to the same data bank. The deferral counts
toward MaxDeferrals. Violation counters in both caches
report same-bank overlap. The counters read zero under the
directed contention tests. The proof is directed, not
exhaustive. Random contention and fairness stay open.

## Verification

New block tests: structural L1D RAM 5 of 5, structural PL2
scheduler 8 of 8, structural aging 6 of 6. Monitor-observed
bounds: aged maintenance ack 9 cycles into a demand stream,
aged lane response 12 cycles into a drain stream, fill
install 10 cycles after landing under a stream. Adjacent
block suites in one invocation: PL2 scheduler 9, sector 8,
waiter 11, reserved-way 12, speculative 14, V5 timing 18,
L1D 23, paired 3, snoop evict 11, CHI issue 4, FO4 front 4,
back 7, relay 17. Total 160 of 160.

B3 stays open: maintenance-port serialization, stored
READY and REPLAY phases, CHI platform binding, composed
concurrent random, neighbour rows, and the cflow_hint
namespace residue from the identity landing.
