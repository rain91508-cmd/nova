# Sustaining wide out-of-order issue with standard cells

Independent microarchitecture and RTL design review • Public evidence and a proposed implementation

## 1. Decision

For a new high-frequency core, **prototype two 16-entry, two-grant integer queues alongside separate memory and FP/vector schedulers**. Give each integer pair two simple ALUs, a local one-cycle dependency path and a common pool of eligible work. Keep payloads stationary. Steer at dispatch using both capacity and producer location. Compare against a 32-entry four-grant unified queue at the **same** total capacity and execution resources. A unified queue is a serious competitor if it routes at frequency, especially when few instructions are ready.

The first investment should be a guaranteed path from **accepted ALU issue to a dependent issue one cycle later**. The next should be avoiding wasted grants from read, write and bypass conflicts. Increase window depth after measuring how often the existing queues actually run out of independent work. A wider picker cannot compensate for unavailable operands.

This is an illustrative design point for a single-thread core, with no supplied ISA, process, workload, frequency or power budget. It targets four scalar integer operations plus two memory address operations in a favorable cycle. FP/vector capacity is separately configurable. It does not promise six sustained instructions per cycle. No product RTL, synthesis library, placed netlist or benchmark trace was supplied for evaluation. The calculations below are analytical. The proposed design has not been synthesized or simulated.

**Constraint interpretation.** Use ordinary library flops, integrated clock gates where available, gates, buffers and muxes throughout the scheduler, operand storage and associated datapaths. Exclude custom CAMs, custom multiported register files, dynamic match lines and memory compilers from the baseline. This is stricter than allowing foundry SRAM. The scope ends at interfaces to caches, translation and other core units. Implementing a whole cache hierarchy in flops would require a separate feasibility review.

### What to count

- Dispatch allocates work. A request indicates eligibility. A grant chooses a candidate. An accepted issue transfers responsibility to the next stage. Execution, writeback and retirement are distinct events.
- Report raw grants, accepted attempts, unique ultimately useful operations and retired architectural instructions per cycle separately. Count a replayed operation once for useful work, and exclude wrong-path work. Identify split stores and fused instructions by parent ID and suboperation ID.
- Optimize retired instructions per second at the power limit. Also report useful issues per second, energy per retired instruction, tail latency and routed area. A 5% IPC loss requires more than 5.26% higher clock to break even at fixed instruction count. Compare over identical binaries and input regions.
- An issue queue (IQ) tracks operations awaiting execution. A reservation station (RS) may hold values or references to values. Vendor names alone do not establish where values live, how many independent arbitrations occur or which paths are single cycle.

## 2. What commercial designs disclose

The following are documented observations. Each design implication is my interpretation. Port counts, allocation widths, queue entries and execution throughputs have different units.

### AMD Zen 5

AMD's [Hot Chips 2024 overview, slides 8–9](https://hc2024.hotchips.org/assets/program/conference/day2/24_HC2024.AMD.Cohen.Subramony.final.pdf#page=8) describes eight-wide dispatch, a unified integer scheduler with an age matrix, greater execution symmetry, six ALUs, three multipliers, three branch units and four address generators. The **vector** side shows three 38-entry schedulers, one per pipe pair. Do not assign those three queues to the integer ALUs. AMD also indexes the [Zen 5 software optimization guide, publication 58455](https://docs.amd.com/r/en-US/57368-uProf-user-guide/Useful-URLs).

**Implication.** Broad sharing for common integer operations reduces stranded ready work. Symmetric eligibility makes multiwinner selection easier. The vector partition is attractive where data movement is expensive. An age matrix answers ordering questions independently of payload location. Neither the slide nor the guide index demonstrates the physical implementation of that matrix in standard cells.

### Arm Cortex-X925

The [Cortex-X925 Software Optimization Guide, issue 5.0, §§2.1, 3 and 4.1](https://documentation-service.arm.com/static/68371fec3f2acc596c2d998f#page=54) gives dispatch ceilings of 10 macro-operations and 20 micro-operations per cycle, with simultaneous class limits of nine S/B, three M, nine V and eight L micro-operations. The ceilings cannot be added. Excess work dispatches in age order subject to constraints.

[Table 3-4](https://documentation-service.arm.com/static/68371fec3f2acc596c2d998f#page=16) gives multiply-accumulate latency of three cycles with a one-cycle recurrence for compatible accumulator forwarding. A 64-bit divide takes 5–20 cycles and excludes another divide while busy.

**Implication.** Encode producer class, consuming input and usable path in the latency contract. A single ready time per opcode loses accumulator throughput or incorrectly wakes another consumer. Resource initiation interval needs separate state. The guide does not establish IQ size, arbitration topology or wakeup circuitry.

### Intel Golden Cove and Crestmont

Intel's [Optimization Reference Manual, vol. 1, 248966-050US, §2.4](https://cdrdv2-public.intel.com/821612/248966-Optimization-Reference-Manual-V1-050.pdf) describes Golden Cove with six-wide allocation, twelve execution ports and eight-wide retirement. These are three different limits. The overview does not prove a physically monolithic RS.

The same manual's **§4.1.6, Fig. 4-3 and pp. 4-5–4-6** gives unusually useful Crestmont detail. Four integer stations serve ALU ports, with multiply/divide capability on two ports. A fifth banked station serves jumps and store data. Memory and vector FIFOs feed more specialized scheduling structures. A memory-destination add can occupy one allocation unit yet later require load, arithmetic, store-address and store-data dispatches.

**Implication.** Deep cheap buffering can be separated from expensive associative selection. Measure FIFO head blocking, and account for the expansion ratio between allocation and execution. A benchmark consisting of instructions with memory operands can saturate internal ports while architectural IPC appears modest.

### IBM POWER9

The [POWER9 Processor User’s Manual v2.0, pp. 35–41 and §25.1.5, pp. 337–338](https://www.setphaserstostun.org/power9/POWER9_um_OpenPOWER_v20GA_09APR2018_pub.pdf#page=337) describes up to six internal operations dispatched per cycle. Four execution slices each have 13 entries and an address and execution issue port. A separate branch slice adds one issue port. Each port picks its oldest eligible operation. Some 128-bit work requires coordinated grants across paired slices. Store address and data can issue separately from one entry. A recirculation queue lets the memory subsystem take responsibility early.

**Source discrepancy.** Page 41 gives 15 branch entries, while §25.1.5 gives 16. The four execution queues total 52 in both accounts. Do not size a model from an assumed resolution of the branch discrepancy.

**Implication.** Local oldest-ready selection scales if the design explicitly handles work that spans slices. The memory handoff needs credits and a precise owner for retries. Nine issue ports do not imply nine independent instructions every cycle.

### Evidence from implementable cores

**Berkeley BOOM.** [BOOM v2, §§3.2–3.3](https://www2.eecs.berkeley.edu/Pubs/TechRpts/2017/Archive/EECS-2017-157.pdf#page=6) reports that a synthesizable 20-entry three-port window was aggressive. Three 16-entry windows for integer, memory and FP removed issue-select from the reported critical path. Register-file read and routing also caused problems. The designers separated select and register read. This is strong implementation evidence for testing partitioning, although capacity and other parameters changed too.

The [BOOM issue-unit documentation](https://docs.boom-core.org/en/latest/sections/issue-units.html) contrasts static slot priority with age-ordered compaction and describes early ALU wakeup versus later writeback wakeup. In the [v4 Chisel selector, lines 226–284](https://github.com/riscv-boom/riscv-boom/blob/53cf7ac2fff66e1e658fca1d40b783e6c45704ba/src/main/scala/v4/exu/issue-units/issue-unit-age-ordered.scala#L226-L284), a configuration permits full slot visibility or parity-based visibility with slot zero shared. Nested loops track claimed ports and claimed operations. Review the synthesized dependency chain across rows and ports. The loop expresses priority and can become a long combinational path. The code version and the earlier paper are distinct evidence.

**XiangShan Kunminghu v2r2a.** Its [IQ design](https://docs.xiangshan.cc/projects/design/en/kunminghu-v2r2a/backend/Schedule_And_Issue/IssueQueue/) describes latency-dependent wakeup pipelines and separate memory wakeup. The [entry design](https://docs.xiangshan.cc/projects/design/en/kunminghu-v2r2a/backend/Schedule_And_Issue/IssueQueueEntries/) tracks issued state, operand source, timing, producer and load dependencies. Failed issue can re-enable an entry. Cancellation overrides simultaneous wakeup. This is a practical reference for how much state early issue can require. A ready bit alone cannot implement selective cancellation.

## 3. Research and patent review

### Research mechanisms worth carrying into RTL

| Study | Principle | Engineering consequence |
|---|---|---|
| Palacharla, Jouppi and Smith, [Complexity-Effective Superscalar Processors, ISCA 1997](https://doi.org/10.1145/264107.264201) | Wakeup, selection and bypass complexity constrain width. Dependence-based queues reduce the active candidate set. | Compare local clusters with a fully shared baseline. Queue-head blocking can hide ready successors. Historical circuit delay numbers do not transfer to a new library. |
| Brown, Stark and Patt, [Select-Free Instruction Scheduling Logic, MICRO 2001](https://www.princeton.edu/~rblee/ELE572Papers/select-free-instruction-scheduling.pdf) | Separate speculative wakeup from slower selection. | A ready producer can lose arbitration. Charge the canceled children and lost port opportunities to the proposal. |
| Ernst and Austin, [Efficient Dynamic Scheduling Through Tag Elimination, ISCA 2002](https://www.eecg.toronto.edu/~moshovos/ACA07/projectsuggestions/ernstd_tag_elimination.pdf) | Many operations arrive with an input already available. Specialize entries by unresolved operand count. | First collect a histogram at allocation. Gating ready operands saves switching. Removing hardware requires physically narrower entries and overflow handling. |
| Kim and Lipasti, [Understanding Scheduling Replay Schemes, HPCA 2004](https://pharm.ece.wisc.edu/papers/hpca2004ikim.pdf) | Selective replay tracks the dependence cone of speculative events, including via tokens. | Bound outstanding tokens, prevent early reuse and provide a conservative mode when exhausted. |
| Tseng and Asanović, [banked multiported register-file study](https://scale.eecs.berkeley.edu/papers/regfile-transcomp05.pdf) | Lower-port banks trade storage and wiring against arbitration and conflicts. | Re-evaluate using flop banks, mapped muxes and physical wiring. Include retry cycles and bypass reads suppressed. |
| Celio and colleagues, [BOOM v2 implementation study](https://www2.eecs.berkeley.edu/Pubs/TechRpts/2017/Archive/EECS-2017-157.pdf) | Splitting the window and staging reads can move the timing bottleneck. | Synthesize the scheduler together with operand delivery. An isolated picker result is insufficient. |

### Patent disclosures as design alternatives

These are technical readings of published embodiments. They establish neither use in a particular CPU nor legal clearance. The failure checks are my own.

| Original assignee and publication | Mechanism | Required review |
|---|---|---|
| AMD [US20230195517A1](https://patents.google.com/patent/US20230195517A1/en) | Early logic treats ready parents as prospective issuers. Late logic blocks children whose parents were not selected. | Measure late veto timing and count empty slots after veto. Confirm all required parents won. |
| AMD [US20140129806A1](https://patents.google.com/patent/US20140129806A1/en) | Evaluate instruction-local readiness concurrently with global cancellation for a load/store pick. | Separate local eligibility from global invalidation. A late veto must precede irreversible state changes. |
| Arm [US11327791B2](https://patents.google.com/patent/US11327791B2/en) | Two queue sections differ in whether a newly awakened operation can participate in the next selection. | Concentrate fast circuitry on only part of the window. Measure how often a critical chain lands in the deferred section. |
| Intel [EP4020189A1](https://patents.google.com/patent/EP4020189A1/en) | Combine wakeup relationships with propagation of speculative load state, including indirect dependents. | Check the load → ALU → ALU case and converging speculative chains. Audit matrix clear, reuse and wire cost. |
| IBM [US20080209178A1](https://patents.google.com/patent/US20080209178A1/en) | Compare dependents of the designated issuer against the oldest previously ready candidate. | Run the ordinary selection and newly ready path in parallel, then merge by age. Verify simultaneous wakeups and multiport conflicts. |

**Priority for a standard-cell project.** Start with deterministic local wakeup and a parallel age comparison. Try a smaller fast section if route delay dominates. Consider predictive parent selection or multi-generation load speculation only after measuring lost dependent cycles. Recovery complexity rises sharply once a tentative result can wake another producer.

## 4. Quantifying the main trade

Consider 32 occupied two-source integer slots, four simple ALU ports and four potential fast result tags per cycle. For eight-bit tags, a fully associative wakeup fabric contains up to 32 × 2 × 4 = **256 equality tests** or 2,048 compared bit positions, before reductions, validity and routing. A broadcast bit reaches 64 source fields. Two 16-entry domains listening to two local fast tags each need 128 fast equality tests, with 32 source fields per local bit. Remote and completion wakeups still need service. Adding two registered remote comparisons per source restores the original comparator count, while shortening the fast wires. Do not claim a 50% total area saving.

One bit per unordered pair represents relative age in N(N−1)/2 bits, excluding validity. The unified case needs 496 bits, two 16-entry queues need 240 and four eight-entry queues need 112. A full directed matrix may ease placement at twice the state. These are logical counts, not area estimates. Age state is distinct from a **dependency** matrix recording producer-consumer edges.

### How many grants does banking cost?

Fix exactly R eligible operations uniformly distributed among the 32 slots without replacement. All ports are identical. Each of B equal banks can grant 4/B operations locally. No cross-bank selection, read conflicts, stalls or replay. Expected grants are

```text
E = B × sum over k = 0..R of
    min(k, 4/B) × C(32/B,k) × C(32−32/B,R−k) / C(32,R)
```

C is the binomial coefficient, zero for impossible draws. This exact calculation describes a single snapshot, with no assumption that successive cycles are independent.

| R eligible | Unified 4-wide | Two pairs | Four singles |
|---:|---:|---:|---:|
| 2 | 2.000 | 2.000 | 1.774 |
| 4 | 4.000 | 3.299 | 2.818 |
| 6 | 4.000 | 3.810 | 3.406 |
| 8 | 4.000 | 3.960 | 3.720 |
| 12 | 4.000 | 3.999 | 3.952 |
| 16 | 4.000 | 4.000 | 3.995 |

At R=4, two pairs would require about 21% more frequency to match the unified queue's grant rate under these assumptions. At R=8 the difference is about 1%. **Measure the distribution of ready counts and their correlation by bank**, especially immediately after a cache miss resolves. If all eight ready operations are on one side, two pairs give only two grants. Active steering can also outperform the random model. These figures predict neither IPC nor clock.

Reproduce the table with Python 3.

```python
from math import comb
for r in (2, 4, 6, 8, 12, 16):
    for b in (1, 2, 4):
        n = 32 // b
        total = sum(min(k, 4 // b) * comb(n, k) * comb(32-n, r-k)
                    for k in range(r+1))
        print(r, b, round(b * total / comb(32, r), 3))
```

**Capacity check.** Little's law gives average occupied entries as admitted operations/cycle × mean residence cycles, provided admission and departure use the same population, including flushed entries. Four integer admissions per cycle at six cycles average residence occupy 24 entries on average. At eight cycles the mean reaches 32, leaving no burst margin. Measure the distribution of blocked dispatch groups. Holding an issued load until data returns can dominate this budget.

## 5. Proposed reference architecture

### 5.1 Queue, resource and timing contract

| Domain | Starting configuration | Selection and operand policy |
|---|---|---|
| Integer A and B | Each 16 stationary rows, up to two enqueues and two issues per cycle | Both lanes accept common ALU operations. One lane per pair supports branch, the other multiply. Place a shared iterative divider on one designated lane with a busy bit. |
| Memory | 20 address rows with two AGU grants, separate 12-row store-data queue with one grant | Two load-capable AGUs, one also store-capable. Allocate store identity and required queue space together. LSQ owns ordering and retry after acceptance. |
| FP/vector | Start with 16 rows, two grants, three sources where needed | Pair compatible pipes. Split long vector operations into tracked beats if datapath width requires it. Reserve future write bandwidth per beat. |
| Dispatch | Six input micro-operations per cycle after expansion, subject to local credits | Accept oldest legal prefix. Count extra internal records such as store-data rows separately. No same-cycle dependence on the final issue grant for free space. |

These are trial parameters. A stream of six integer operations admits four per cycle at most. A stream of stores is limited by store data and the store-capable AGU. Six simultaneous scalar issues require a suitable mix and actual operand bandwidth. Width beyond six can drain a backlog only. Account for rename, retirement, branch recovery and LSQ capacity before attributing a limit to the IQ.

```text
rename + busy table + lane-by-lane source bypass
                |
       dispatch steering and reserved credits
        /          |           |            \
    INT A        INT B       AGU / STD      FP/vector
   2 grants     2 grants     2 + 1          2
      |            |            |            |
   local read / bypass      LSQ handoff     FP read
      |            |            |            |
    ALUs         ALUs       load return     FP pipes
   local wake    local wake   (within each pair)
      +-- registered remote wake and committed-to-deliver results
```

### 5.2 Dispatch and age

1. Build the set of legal destinations from opcode, source class, special restrictions and reserved enqueue credits. Precompute small counters for free rows, ready pressure and nonpipelined unit occupancy.
2. Prefer the location of the last expected input when a short chain is likely. Break ties by available space, recent issue pressure and rotating priority. If both sources are pending in different clusters, favor the later expected producer. On uncertain latency use load balance. Avoid pinning an entire fanout tree to one pair.
3. Maintain tentative per-group counts and producer assignments for earlier lanes in the same group. A later lane reads the youngest older matching rename result. Parallel prefix logic or staged steering must prevent a six-lane serial cost computation. If steering is pipelined, reserve credits until arrival or squash.
4. Allocate unique free rows from registered masks. For each new row, all surviving older rows precede it and same-group order follows program order. Invalidate killed rows. On reuse replace every relation involving that row. Retain original age on retry. A replay inserted from elsewhere needs an original order key, not a new dispatch timestamp.

For a single dispatch stream, the triangular matrix works with out-of-order issue and stationary rows. For SMT, define a global admission order or separate per-thread age and a fair thread arbiter. Do not compare unrelated ROB indices. Add per-thread minimum capacity and work-conserving borrowing if starvation appears.

### 5.3 Fast control and selection

Keep the control plane narrow. Store valid, slot generation, operation ID, class mask, source tags/types and readiness, bypass source, pending issue state and kill information locally. Store immediate, full opcode, PC reference and remaining control in a separately enabled payload array. Read only selected payloads. Reset validity and control required for correctness. Qualify unreset data with valid.

For each compatible lane p and row i, the conceptual oldest-ready equation is

```text
request[i,p] = live[i] & !pending[i] & operands_usable[i,p]
             & class_ok[i,p] & unit_available[p] & resource_ok[i,p]
             & order_ok[i] & !kill[i]

win[i,p] = request[i,p] &
           !OR_j(request[j,p] & older[j,i])
```

This is a **one-port** equation. Independent copies may grant the same row twice. For a pair, form three disjoint classes, A-only, B-only and flexible. Compute the oldest A-only, oldest B-only and two oldest flexible rows. Enumerate legal distinct assignments from that set including empty lanes. Pick maximum occupancy, then the oldest sorted pair, then a rotating lane tie-break. This is exact for two lanes with only per-lane eligibility. A flexible old add and a younger A-only branch must issue together when B can take the add.

A shared read bank or future write conflict can invalidate this reduction. A third flexible row may be the only compatible partner. Either include extra candidates or accept a counted bubble. A useful timing alternative divides 16 rows into four groups of four, extracts local top two per class and merges lists in a balanced tree. Compare matrix reductions, order-tag compare trees and a simpler greedy selector after routing. Avoid serially applying a full priority encoder four times.

**Fairness corner.** Maximum occupancy can perpetually defer a paired operation or resource-heavy row. Above a programmable wait threshold reserve its required ports for the next legal opportunity. Under continuous traffic, bound the wait for an eligible operation assuming downstream progress. A blocked divide must not freeze independent adds.

### 5.4 Wakeup and data alignment

Define cycle t as the selection interval ending at the edge that registers an accepted grant. Register read occupies t+1 and single-cycle execute occupies t+2. A child selected in t+1 reads or chooses a bypass in t+2 and enters execute in t+3. Forward the parent's t+2 result to that child's execute input at the boundary. Keep the control prediction and the actual data path aligned.

| Interval | Producer P | Consumer C | Necessary condition |
|---|---|---|---|
| t | Select P, confirm resources | Waiting | Accepted P generates local next-cycle notification |
| t+1 | Read P | Select C | C has a guaranteed P bypass and all other operands |
| t+2 | Execute P | Read C, select forwarding | P result meets the capture edge |
| t+3 | Write or retain P result | Execute C | The matching data and producer identity arrive together |

This design assumes **guaranteed read access for an accepted early-waking producer**. A tentative read grant cannot drive unconditional wakeup. For response paths with possible rejection, delay wakeup until confirmation or add replay. Registering a new stage between every wake and selection doubles a one-cycle recurrence interval unless a separate fast dependency path remains.

Implement the local loop with one-hot accepted producer rows and predecoded matches where useful. Compare two alternatives. First, mux the selected destination tag, compare it to waiting local sources and latch readiness. Second, compute local dependency bits in advance and OR the selected producer rows into consumer wake bits. The second trades comparator depth for a matrix and clear/reuse logic. At 16 rows and two sources a dense local per-source producer matrix has 512 bits before validity. External producers still need another wake path. Never index a retired producer slot without lifetime protection.

Start with remote consumption one selection cycle later than local. For multi-cycle fixed-latency functions, schedule wakeup from a shift register or calendar indexed by the **earliest safe consumer issue**, considering operand, lane and bypass availability. If a consumer misses the promised bypass cycle, redirect it to a retained result or the PRF. Transient availability cannot be latched forever as a bypass choice. For divide and unpredictable loads use confirmed return initially.

**No lost wakes.** At insertion merge the busy-table snapshot, older same-group producers and all matching live completion events crossing the dispatch stages. Include the event on the insertion edge. Use a persistent ready source or a result buffer for consumers arriving after a broadcast. On a flush, invalidate wrong-path entries and outstanding notifications. Tag reuse requires a generation or proof of quiescence covering delayed completions, cancellation, writeback and bypass. A generation counter that wraps with old traffic in flight is insufficient.

### 5.5 Operand delivery is part of the issue problem

Four two-input ALUs and two two-input AGUs can demand **12 scalar reads** in one cycle before store data. Four integer destinations and two returning loads can demand six writes if their completion cycles coincide. A 192 × 64-bit scalar physical register file (PRF) contains 12,288 data flops before parity, read muxes, write decoding, replication or scan. A literal twelve-read implementation represents 12 × 64 independent 192-to-1 bit selections before optimization. Banking does not save much if every consumer still sees a full crossbar.

| Storage organization | Benefit | Dominant cost or trap |
|---|---|---|
| Tag-only IQ plus shared flop PRF | Small stationary entries and simple wakeup payload | Many-wide read muxes, central wires, completion contention |
| Value-capturing RS | Ready inputs travel with the operation, reducing issue-time reads | Dispatch reads, wide result broadcasts and many possible writes. Two 64-bit operands in 32 rows add 4,096 data flops. |
| Local result retention plus banked PRF | Reuse recent results without full PRF reads | Lifetime tracking and fallback after eviction. A predicted hit must be checked. |
| Replicated PRF | More local read capacity | Every replica must receive coherent writes. Replication does not solve write fan-in. |

**Concrete first experiment.** Use eight 24-entry scalar banks, each with two read muxes and one write path. Interleave physical indices and rotate allocation across banks. Compare with four 48-entry banks and with a full-port reference. Two reads per bank provide 16 aggregate reads, yet three distinct operands in one bank still conflict. Coalesce identical reads, eliminate zero/immediate reads and suppress guaranteed bypass reads. Restrict routes only where every legal operand retains a fallback. Budget store data, scalar-to-vector moves and branch operands too.

At selection, precompute bank demand per row. Use local candidate selection followed by a bank arbiter for the finalists. Grant each operation all required reads together. Reserve them for its read cycle before launching fast wakeup. This arbiter may itself be the longest path. If so, preassign read slots or stage arbitration for noncritical consumers and keep a small guaranteed fast subset. A three-source instruction needing three distinct values from one two-read bank requires staged operand collection or another path. Retain partial data in a collector with an ID, flush handling and a guaranteed completion opportunity.

For perspective, with twelve distinct independent uniform bank choices and no bypass, the expected reads served by eight two-read banks without retries are **8 × [2 − 2(7/8)^12 − 12(1/8)(7/8)^11] ≈ 10.02**. This counts individual reads, not complete operations. Correlated indices, operand sharing and all-or-none arbitration change the result. The naive bank proposal must earn its place through measured conflict rates.

Reserve deterministic destination bank and write cycle at acceptance using a rotating bit calendar per bank. Example: a three-cycle producer accepted at t and one-cycle producer at t+2 collide if both target the same bank at t+3 under equal downstream staging. Deny or reroute the latter. Variable returns need a credited completion buffer, fair drain and a valid forwarding path until written. Reserve buffer capacity before launching non-backpressurable work. Stop fixed-latency launches selectively to drain old returns. Avoid a cycle in which the oldest instruction waits to write while younger reservations consume every slot.

### 5.6 Memory, failed issue and speculation

- Keep address and data eligibility independent. Both pieces reference one store identity. A store may forward only matching valid bytes under the memory-order rules. Externally visible stores require architectural permission. Keep fences, atomics and device accesses under explicit ordering controls.
- A ready load still needs LSQ permission, address resources and downstream credits. Begin with conservative checks, then evaluate a memory-dependence predictor with violation detection and replay. Register readiness does not imply memory independence.
- Manage ownership as waiting → granted/pending → accepted by execution or LSQ. Rejection returns the surviving operation to waiting. Flush removes younger state at any point. A successful transfer frees the IQ row only when a downstream structure owns every remaining retry obligation. An issued marker prevents duplicate transfers while a response is in flight.
- For speculative hit wakeup, allocate a token before use and propagate unions of unresolved parent tokens through descendants. On a miss, cancel the affected work, invalidate pending data and ready state, and restore retry eligibility. For token exhaustion, disable prediction for the new load. Recycle tokens only after all possible references are cleared or made distinguishable.
- A load L waking A, then A waking B, is the minimum directed case. If L misses after B is granted, cancel both A and B even when B has no direct L tag. Cover two speculative loads feeding one child. If descendants can leave all recoverable queues, retain a replay log or flush and restart from a safe checkpoint. Neither invalid results nor speculative exceptions may retire.
- Resolve collisions by identity first. Flush overrides activity on a killed operation. A cancellation defeats its matching speculative wake. An independently verified completion can supply the real value if it belongs to the live generation. Do not silently lose that completion when clearing speculation.

## 6. Standard-cell implementation review

| Risk | RTL and physical action | What to inspect after mapping |
|---|---|---|
| Tag broadcast | Split local fast from delayed remote paths. Replicate registered drivers near row groups. Gate comparisons for invalid or ready sources. | Fanout, transition, route length, clock load and actual switching. Gating inputs may leave comparator area intact. |
| Oldest selection | Generate balanced reduction trees, predecode stable masks and isolate late vetoes. Compare triangular age storage with duplicated rows. | Longest path from ready through conflict resolution to next wake. Look for hidden priority chains and high-fanout inversions. |
| Payload read | Use one-hot gated data with balanced OR trees or binary tree muxes. Place payload groups by consumer. | One-hot validity, glitches, mux depth and control fanout. Compare both netlists at equivalent constraints. |
| Allocation | Registered credits, multiple independent free-row encoders, per-row enables and explicit same-bundle age updates | Dispatch-to-row write timing and accidental wide reset or hold muxes. Verify full/empty transitions. |
| Operand and result fabric | Floorplan each pair with its ALUs, fast comparators and forwarding muxes. Pipeline remote links. | Read/return crossbars, bypass-to-ALU critical path, congestion between banks and execution, hold fixes. |
| Power and test | Infer library clock gates on stable groups through supported flows. Supply scan enable. Avoid manual logic on clocks. | Scan shift and capture, clock gating checks, reset release, activity on stalled queues, clock-tree power. |

Use static CMOS logic supported by the library. An equality array inferred from RTL is functionally associative even though it maps to gates. Audit mapped cell types and unresolved black boxes. No ideal RAM, zero-delay multiport read or uncosted custom priority circuit belongs in the comparison. Keep placement and routing constraints realistic. A multi-cycle exception is valid only with a provable functional multicycle protocol.

**Fallback order if timing fails.** First identify the failing arc. If it is destination mux → match, try precomputed local edges. If it is ready → grant, shorten eligibility masks and compare a smaller fast section. If it is grant → read arbitration, partition bank access or collect operands earlier. If it is data bypass → execute, simplify the forwarding mux and shorten wires. A faster selector cannot repair a late data path. If a wider unified implementation wins routed throughput and power, use it.

## 7. Verification and decision plan

### Non-negotiable invariants

1. Every accepted grant names a live, compatible, unflushed operation with all required resources. Each port accepts at most one operation. Each single-issue operation is accepted at most once per attempt. A synchronized pair is atomic. Store halves have independent completion bits.
2. For live distinct rows, exactly one age direction holds. Check transitivity, no self-age and relative order against an unbounded simulation serial number. Check wraparound, flush plus enqueue and same-edge reuse.
3. Every consumed operand equals the youngest older defining operation's value or its valid architectural source. Check physical identity, generation, lane, bypass cycle and type. Compare against a shadow scoreboard independent of the implementation.
4. No read bank, result buffer, FU initiation slot or write calendar position is oversubscribed. Credits equal capacity minus occupied and reserved entries. Return credits exactly once, including flush and rejection.
5. No canceled producer can leave a surviving dependent marked ready solely from that producer. No late result writes a recycled destination. No killed store escapes. Check retirement order and exceptions with an ISA reference model.
6. Assuming eventual memory response and downstream progress, any continuously eligible survivor eventually issues. Prove with a bounded fairness rule where possible. Check progress under saturated fixed-latency traffic, replay storms and a collector holding partial operands.

Use a small formal configuration with four rows per pair, short tags and forced wraparound. Exhaustively compare the two-port picker to all legal assignments with resource constraints disabled, then enable constraints and report any intentional lost grants. At full size combine assertions, constrained random testing, instruction-level differential testing and gate-level checks for reset and clock gating.

### Experiments that distinguish causes

| Stimulus | Expected observation or failure signature |
|---|---|
| Single dependent add chain, then four independent chains | One local issue per cycle after warmup for the single chain. Independent chains expose width, steering and read limits. Force alternating clusters to measure the remote penalty. |
| Older flexible add plus restricted younger branch, mixed multiplies and divides | Both compatible lanes fill. A busy divider blocks only work needing it. |
| One producer with many waiting children, simultaneous two-source wake and enqueue | No lost wake, duplicate grant or stale bypass after a delayed pick. Measure cycles to drain each bank. |
| Repeated same-bank reads, three-source operations and converging result latencies | No deadlock. Count bank rejects, staged collects and write deferrals separately. |
| Load hits, misses, translation stalls, partial store forwarding and memory-order violations | Distinguish true dependence, predictor error, LSQ rejection and downstream replay. Count discarded descendants per miss. |
| Branch flush coincident with writeback, new allocation, replay and delayed remote wake | Only surviving generations update state. All credits reconcile. |
| Long blocked head with many independent younger operations | Compare FIFO staging, full associative and split windows for dispatch blockage and exposed ready work. |

Run representative compiled workloads in addition to kernels, including branch-heavy compilation, pointer chasing, database-style probes, dense vector loops and mixed integer/FP code. Use common warmup, regions and cache state. Weight regions by dynamic execution and report per-workload regressions alongside geometric mean speedups. Avoid a fixed issue trace that would hide feedback from branch recovery and cache timing.

### Instrumentation and down-selection

For every cycle compute an offline maximum matching over all ready entries and compatible ports. Recompute with bank visibility, then with actual read/write and downstream constraints. Compare with accepted grants. With shared multi-resource constraints use enumeration or an integer solver as the offline oracle. The successive gaps estimate losses from placement, resources and picker policy. The order of imposed constraints affects attribution. Count lack of ready work separately. To measure latency-induced lost readiness rerun the timing model with ideal local/remote forwarding.

Record occupancy and ready histograms, blocked dispatch prefixes, oldest wait, cross-cluster dependencies, available versus used bypasses, read/write conflicts, queue residence, replay amplification and energy per useful issue. Include counts of wrong-path issues. Cross-check counters against an operation-ID trace.

| Step | Controlled comparison | Decision |
|---|---|---|
| A | 32×4 unified, 2×16×2 paired and 4×8×1 private, same total rows and pipes | Establish the loss from reduced visibility and gain in routed frequency. |
| B | Balance-only versus producer-aware steering, zero versus one extra remote cycle | Keep affinity only if saved chain cycles outweigh imbalance. |
| C | Age matrix versus hierarchical priority, deterministic tag wake versus precomputed local edges | Choose using full loop slack, dynamic power and useful throughput. |
| D | Ideal ports as a performance bound, then mapped full-port, banked and retained-result variants | Charge all arbitration, retry and storage. Reject any design without guaranteed progress. |
| E | Confirmed loads, direct-child speculation, then transitive replay | Add speculation only for measured net benefit after recovery, verification cost and energy. |
| F | Scale entries and widths separately, then vary dispatch and retirement | Establish whether deeper lookahead or more execution bandwidth actually helps. |

For each finalist use the same cell library, PVT corners, clock uncertainty, input/output timing, floorplan methodology, scan assumptions and comparable utilization. Sweep clock targets through synthesis and place-and-route. Run extracted setup and hold analysis, electrical and routing checks and workload-driven power analysis. Include the PRF, steering, completion, bypass, pipeline registers and recovery fabric in area and power. Repeat close comparisons across placement seeds.

**Recommendation to the RTL review board.** Build the unified and paired scalar variants with deterministic wakeup first. Require correct one-cycle local recurrence, no lost events and a demonstrated starvation escape before adding predictive scheduling. Choose the lowest-energy design meeting throughput and area targets after routing. If the paired variant loses mainly at four to six ready operations, revisit steering and limited shared visibility before enlarging every bank. If both variants are usually operand-starved, invest in operand delivery or memory latency instead of additional select ports.
