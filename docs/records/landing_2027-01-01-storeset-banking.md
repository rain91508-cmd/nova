---
kind: landing
date: 2027-01-01
topic: storeset-banking
queue-id: LSQ-25
blocks: [LSQv2_Block, LSQv2_StoreSetCL]
supersedes: []
---

# StoreSet SSIT/LFST banked dispatch read

Human-ruled 2027-01-01: bank the StoreSet
SSIT and LFST dispatch reads, with configurable
bank counts and ports per bank. Total dispatch
presentation is unchanged.

Audit at parity: SSIT is 1024 rows of about
9 bits, read by up to 8 dispatch queries in
each cycle (LoadInsertPorts 4 plus
StoreInsertPorts 4). The indexed-read form
grills on R over 4 and R by E at 8192. LFST
is 64 rows of two slots, read on each SSIT
hit, up to 8 reads in each cycle. The
storeList is direct-indexed RAM in the RTL
form (StoreSetCL 2), not a CAM read, and
takes no change.

The one form difference from RAW and RAR:
the predictor is performance-only, and RAW
and RAR backstop correctness. A bank-port
denial therefore never stalls dispatch. A
denied SSIT read returns the miss form. A
denied LFST read returns no producer, and a
granted SSIT strict bit still stands, so a
strict load keeps its frontier wait.

Mechanism landed:

- SsitBanks = 4 and SsitBankPorts = 4 are
  the defaults at every tier. The bank
  select is the low bits of the SSIT index.
  Each bank holds 256 rows and grants at
  most 4 dispatch reads in each cycle.
  Program order is the order of the queries
  in the cycle's dispatch presentation. The
  earliest queries in that order take the
  grants. Later queries in the same bank
  take the denial form.
- LfstBanks = 4 and LfstBankPorts = 4 are
  the defaults at every tier. The bank
  select is the low bits of the SSID. Each
  bank holds 16 rows and grants at most 4
  dispatch reads in each cycle, program
  order first.
- Total presentation stays LoadInsertPorts
  plus StoreInsertPorts check_inst queries
  in each cycle. Only the per-bank grant
  counts cap the reads that land. No stall,
  queue, or retry stands on the dispatch
  path.
- The buffered alloc_store SSIT lookup and
  LFST write take the same bank ports. A
  denied lookup takes the miss form: the
  storeList record carries an invalid ssid
  and no LFST write runs. A denied LFST
  write drops the write only, and the
  storeList record keeps its real ssid. The
  two denial forms differ in the ssid the
  record carries. Clear edges stay identity-guarded,
  so a dropped write leaves no stale slot.
- Training writes, threshold and strict
  sweeps, and LFST clear and resurrect
  writes take a dedicated write path in
  each bank and are never denied. The LFST
  validity invariant keeps its stated form.
  The squash walk stays a broadcast
  predicate scan, unchanged by banking.
- Read-audit effect at parity: one SSIT
  bank grants 4 reads over 256 rows, and
  one LFST bank grants 4 reads over 16
  rows. The LFST bank passes the
  indexed-read budget. The SSIT bank
  exceeds the R by E budget at 1024,
  human-ruled 2027-01-01 for dispatch
  coverage: 4 ports in each of 4 banks
  serve the 8-read presentation unless
  over half the queries land in one bank.
  The cost is prediction loss on such
  bursts, performance only.

Judgment calls, strikeable: grants serve
program order first within each bank, with
no waiting-age state, because a denial
returns in the same cycle and no presenter
holds. The alloc_store lookup and LFST
write share the dispatch bank ports rather
than taking dedicated ports, because both
are buffered and a denial degrades to the
miss form.

Code conformance is owed in the deviation
chat: bank partition, per-bank grant
arbitration with miss-form denial, alloc
port sharing, and dedicated clear and
training write paths. Queue LSQ-25 carries
the residue.
