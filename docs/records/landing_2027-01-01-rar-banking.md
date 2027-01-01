---
kind: landing
date: 2027-01-01
topic: rar-banking
queue-id: LSQ-24
blocks: [LSQv2_Block, LSQv2_LoadQueueRAR, LSQv2_LQSupport, LSQv2_LSQParentCL, LSQv2_LoadUnit, LSQv2_LoadQueueReplay]
supersedes: []
---

# RAR banked CAM

Human-ruled 2027-01-01: bank the RAR CAM by
the hashed address, as RAW. Make the bank
count and the ports for each bank configurable.
The total CAM request ports stay unchanged.
Defaults analogous to RAW: 4 banks, 2 ports
for each bank. Baseline Nova 372f017 plus the
uncommitted RAW banking batch. Uncommitted at
landing.

Audit: RAR holds 96 entries at parity. The
key is 16 bits. Presentation is 3 queries plus
1 release in each cycle. Search endpoints are
4 by 96 by 16, 6144, over the 4096 CAM budget.
Banking by the low hash bits is exact. The
key is the whole compared field. One line
names one bank on the registration side, the
query side, and the release side. No match
crosses a bank.

- `RarBanks = 4` and `RarBankPorts = 2` are
  the defaults at every tier (Block 2.3, 2.4).
  The total presentation width stays
  `LoadPorts` queries plus one release in each
  cycle. Config asserts: `RarBanks` is a power
  of two, `RARSize mod RarBanks == 0`,
  `RARSize / RarBanks >= 2`, and
  `1 <= RarBankPorts <= LoadPorts` (Block 2.6).
- The bank select is the low bits of the
  16-bit hash key (RAR 0). Each bank holds 24
  entries at parity, 6 at minimal. Each bank
  has its own FreeList. A registration
  allocates in its own bank only. A full bank
  Nacks with `C_RAR`. The wake reads the own
  bank only (`rar_bank_full[bank]`, margin
  `LoadPorts` free entries in the bank).
- Each bank grants at most `RarBankPorts`
  query scans in each cycle. Denial needs
  three cacheable queries for one bank in one
  cycle at the defaults. A denied lane holds
  its whole s2 bundle at the presenter: no
  allocation, no query, no RAW registration,
  no forwarding query, and no PA read. The
  lane presents again in the next cycle. Grant
  arbitration serves the longest-waiting
  presenter first for each bank. Waiting age is
  the count of cycles the presenter has been
  denied for that bank. A denied presenter
  therefore outranks a presenter that arrives
  later. An NC request scans no CAM and takes
  no query port. It still allocates its
  registration in its bank in its presentation
  cycle.
- No query queue stands inside RAR. That is
  the one form difference from RAW. A queued
  RAR query breaks three couplings: the
  born-released fold window covers two
  cycles, an older query must see a younger
  registration from the next cycle, and the
  response is deterministic at N+1 with the
  PA read in the presentation cycle. The
  presenter stall shifts the whole
  presentation cycle and keeps each coupling
  in its stated form. A denied park iteration
  stalls whole, so the re-query scan and the
  PA-read attempt stay coupled (LoadUnit 3.5).
  The first denial edge cancels a pending
  early pop. An early-fired pass takes the
  nack at that edge, as on forwarding overflow
  (LoadUnit 3.8).
- The release scan has a dedicated port for
  each bank. One release names one bank. A
  release is never denied, and the
  exactly-once producer contract is unchanged.
  The release mask reads one bank only.
- Read-audit effect at parity: one bank query
  search is 2 ports by 24 entries by 16 key
  bits, 768 endpoints. The release search is
  1 by 24 by 16, 384 endpoints. Both pass the
  CAM budget. The squash mark and the frontier
  free stay broadcast predicate scans over all
  96 entries.

Judgment calls, strikeable: the wake margin
is `LoadPorts` free entries in the own bank,
not the old global `2 x LoadPorts` form. The
margin covers a maximal same-bank allocation
in one call. Admission stays exact per
request, so the margin is a wake form only.
Grant arbitration is longest-waiting presenter
first. The waiting age is presenter state. No
grant queue stands in RAR.

Code conformance is owed in the deviation chat:
bank partition, per-bank FreeLists, grant
arbitration with presenter stall, park-iteration
stall, early-pop denial edge, and the own-bank
wake. Queue LSQ-24 carries the residue.
