# DTLBProbeCL — DTLB translation and the VIPT speculative L1 probe — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Decisions in Force. 1. Interfaces (1.1 Translation Request. 1.2 DTLB Request. 1.3 DTLB Response. 1.4 Speculative L1 Probe. 1.5 L1 Probe Response. 1.6 Translation Result). 2. Internal State. 3. Functionalities (3.1 `translate_req`. 3.2 `dtlb_resp`. 3.3 `dcache_va_probe_resp`. 3.4 DTLB Miss Recovery. 3.5 Walk-Drain Signal). 4. Timing. 5. Simplifications and Explicitly Out of Scope.

> **Parent spec:** Block §2 (`ReqTagW`, `DTLBPorts`), Block §3.1 (`translate_req` / `translate_result`), Block §3.3, Block §5 (`memory_type` encoding and classification), Block §3.6 (status publication table)
> **Wiring parent:** Parent §1.2a (the `translate_result` fan-out), §3.4 (the two `tlb_walk_done` carriers)
> **Consumers:** LoadUnit §3.1/§3.2, StoreUnit §3.1, LRQ §3.2 (`C_TM`)
> **Implementation:** `pymtl3/o3/dtlb_probe_cl.py`

The DTLBProbeCL is a sub-block of the LSQ. The block owns DTLB translation and the VIPT speculative L1 D-Cache probe. The block holds the in-flight translation state. The block sends DTLB requests with virtual addresses. The block sends speculative L1 probes with VA indexing. The block routes physical addresses back for tag comparison and re-issue.

## 0. Decisions in Force

The LSQv2 variant is declared at Block §0. This file follows that declaration.

- **The request tag is a bit field.** The request tag is `[is_sq:1][is_frag1:1][idx:N]`, with `N = IdxW(max(VLQSize, VSQSize))` and `ReqTagW = N + 2`. Block §2 declares the width. This file carries no local width definition. Decoding is pure bit extraction: `idx = tag & ((1 << N) − 1)`, `is_frag1 = (tag >> N) & 1`, `is_sq = (tag >> (N + 1)) & 1`. No offset arithmetic exists. The same encoding keys the D-Cache tag. The same encoding keys every `translate_result` / `dcache_resp` routing decision.
- **Routing is not identification.** The tag routes only. The `C_TM` wake matches on the response's `tlb_hint`, which the requester supplies and this block echoes unchanged (§1.1, §1.6).
- **The tables key on identity.** Both §2 tables key on `(is_sq, tlb_hint)`, not on the routing tag. Two requests that share one tag hold independent entries (§2, §1.6).
- **`idx` is the requesting entry's id in its own queue.** `is_sq = 0` gives the VLQ id `lq_idx` (LoadUnit §3.1 #2). `is_sq = 1` gives the VSQ id `vsq_id` (StoreUnit §3.1 #3). A cross-line scalar store's two `translate_req` calls sit under one VSQ entry. The two calls therefore carry the same `idx`. The tag does not tell the responses apart. Each request carries its own line-specific `vaddr`. Each response is attributed by `tlb_hint`. The store side presents `is_frag1` as `0`. No store-side line index exists. The load side uses the same bit as its fragment-splice selector, for its high-side pass. The bit stays in the encoding.
- **The VIPT speculative L1 probe.** The probe channel and its mechanics belong to this block. LoadUnit owns only the `l1_hit` speculation consumer. No probe-skip decision port exists. The L1 probe fires regardless of `isCacheable`. The probe is VA-indexed and never reaches the bus. This block issues the probe in parallel with the DTLB request (§3.1). That parallel issue makes the probe speculative.
- **Faults are descriptors.** `fault` on `dtlb_resp` and on `translate_result` is a fault descriptor (`fault_code` / `fault_addr` / `fault_addr2` / `fault_inst`), never a bare int. The DTLB request carries a per-request self-contained VM context.
- **Classification runs in this block.** `classify()` runs in this block at translation time. Its result is `translate_result.memory_type`. Block §5 owns the encoding, the PMA+PBMT precedence, and the `isCacheable` predicate. This block owns only the call site and the field. This block restates neither the encoding nor the pseudocode.
- **The command class has four values (CA-3).** `cmd ∈ {ld, st, atom_w, cbo_m}` is the `translate_req` command class, not a boolean (`cbo_m` / `CMD_CBO_M = 3` serves `Zicbom` `cbo.{clean,flush,inval}`, checking read-or-write permission without requiring PTE `D = 1` while reporting Store/AMO Page Fault on failure). The class rules stand at §1.1.
- **The `C_TM` wake is the per-request match.** The wake is the returning `translate_result` whose `tlb_hint` equals the entry's `tlb_hint_id` (§1.6, §3.1). No epoch level exists and nothing is stamped. No stale re-arm exists. TLBI squashes all uncommitted instructions of the tid (Block §6.7). `tlb_walk_done[tid]` keeps only its outstanding-set-empty meaning (§3.5). The carrier is not an epoch. A level cannot name which walk completed.
- **No UnalignQueue exists.** A cross-line scalar store is two ordinary cflows under one VSQ entry. Each cflow has its own PA and its own `memory_type`. No second-address home exists. No high-side `translate_req` pass exists on the store side. The `is_frag1` bit is not a line index on the store side. This block never sees a second address. This block sees two ordinary requests with two ordinary tags.
- **`DTLBPorts` is a service width.** The service rule, the per-cycle bound, and the derived census stand at §1.1.

## 1. Interfaces

### 1.1 LSQ Parent → DTLBProbe: Translation Request (CalleeIfcCL)

| Method | Args | Description |
|--------|------|-------------|
| `translate_req` | `(tag, vaddr, tid, cmd, tlb_hint, force_virt = False)` | Request DTLB translation and a speculative L1 probe. `tlb_hint` is a real field of this request. The hint is the per-request match datum that the `C_TM` wake compares against. The hint rides in addition to `tag`. The hint does not ride the tag, and `ReqTagW` is unchanged (Block §2). The requester supplies the hint. The hint is not `tag`: `tag = [is_sq][is_frag1][idx]` cannot identify one cflow of a multi-cflow uop, because `idx` is per-uop and `is_frag1` is one bit. Two cflows of one vector uop on different pages return indistinguishably on `tag` alone. The load side supplies `tlb_hint := lrq_idx` (LRQ §1.1/§3.2, LoadUnit §3.1 #2). The store side supplies a transaction-table slot id (PSQ §1.3/§2, StoreUnit §3.1). This block echoes the hint unchanged on the response (§1.6). `cmd` is the four-valued command class `cmd ∈ {ld, st, atom_w, cbo_m}` (§0, CA-3). `ld` serves an ordinary load cflow (LoadUnit §3.1 #2). `st` serves an ordinary store cflow (StoreUnit §3.1 #3). `atom_w` serves a non-LR atomic and SC (StoreUnit §3.1 #3) as well as the `is_amo_half` load cflow (LoadUnit §3.1 #2). `cbo_m` (`CMD_CBO_M = 3`) serves `Zicbom` `cbo.{clean,flush,inval}` (StoreUnit §3.1 #3). A store-only page therefore faults with the store class at both halves. No `is_load` boolean exists. `tag` is the §0 bit field (`[is_sq:1][is_frag1:1][idx:N]`, `ReqTagW = IdxW(max(VLQSize, VSQSize)) + 2`, Block §2). `force_virt` overrides the CSR-derived `VMContext.force_virt`. The in-core MMU keys on the override for hlv/hsv (MMU §3.11). The context is latched at acceptance. A forced request takes the two-stage walk (MMU §3.5). |

No era field rides this request. This block neither knows nor needs an era. Freshness is structural. TLBI squashes every uncommitted pass of the tid (Block §6.7). In-flight responses drop under kill-then-drop. `tlb_hint` alone answers which request. The load-side hint is `lrq_idx`.

Requests issue as per-consumer probe groups. The LQ VA-probe group is `DcacheReadPorts` (= 3) wide. The SQ VA-probe group is `storeAddrPorts` (= 2) wide. The two groups are independent (Block §3.1). The shared DTLB's service rule is property 2 of the census below. Group membership is by side. Vector-load probes ride the LQ group through the `LoadPorts` instances. Vector-STA probes ride the SQ group. An entry-driven re-translation rides the group of its own side. The two widths are the groups' per-cycle service widths. The DTLB service bound stays `DTLBPorts`. Load-side probes take priority for L1D probe-track entries (Block I21). An excess store-side probe drops. The drop reports `l1_hit = False`. The store proceeds on its PA path. An excess load-side probe waits and retries.

**`DTLBPorts` = `LoadPorts + storeAddrPorts + VStoreAddrPorts + 1` (= 7 at the current parameter values).** `DTLBPorts` is the upper bound on `translate_req` calls per cycle. The census of a legal cycle is:

| # | Requester | Count |
|---|-----------|-------|
| 1 | `LoadPorts` — the scalar load instances | 3 |
| 2 | `storeAddrPorts` — the scalar STA instances | 2 |
| 3 | `VStoreAddrPorts` — the vector STA instance | 1 |
| 4 | The entry-driven re-translation (a Nacked cflow's own retry) | 1 |
| | **Total** | **7** |

Two properties of that count are normative (Block §2.3):

1. **The load side contributes `LoadPorts`, and nothing more.** `LoadPorts` is the scalar load instances. One of those instances also serves the vector cflow path. A vector load's translate is therefore not a separate requester. The Vector-LDU cflow former issues through those same instances (LoadUnit §3.1a). The count is not `VLoadPorts + LoadPorts`.
2. **`DTLBPorts` bounds the call rate, not the DTLB's own service latency.** This block owns the arbitrated service. The block accepts `min(DTLBPorts, count)` requests per cycle. The rest wait in place. A legal cycle never presents more than `DTLBPorts`. The `DTLBPorts = 1` default does not stand (Block §2.6).

### 1.2 DTLBProbe → MMU (in-core): DTLB Request (CallerIfcCL)

| Signal | Width | Description |
|--------|-------|-------------|
| `dtlb_req(tag, vaddr, tid, cmd, tlb_hint, force_virt)` | — | DTLB translation request (VA → PA) to the in-core MMU. The producer is the in-core MMU, not the TB responder (MMU §1.9). The wire form is unchanged. The probe forwards the request's `force_virt` into its MMU walk. A forced request takes the two-stage GVA→GPA→SPA walk. The command class `cmd ∈ {ld, st, atom_w, cbo_m}` rides through verbatim (§1.1, CA-3). The MMU applies the access class that the request was made under. `tlb_hint` rides this request solely for the MMU's echo on `dtlb_resp` (§1.3). The MMU does not interpret the hint. The MMU does not store the hint beyond the response it answers. The request carries a per-request self-contained VM context: `LSQToDTLBReq` extended with size/cur_priv/MPRV/MPP/SUM/MXR/v/force_virt/satp/vsatp/hgatp/hade_m/hade_h. |

### 1.3 MMU (in-core) → DTLBProbe: DTLB Response (CalleeIfcCL)

| Method | Args | Description |
|--------|------|-------------|
| `dtlb_resp` | `tag: int, paddr: int, fault: FaultInfo, miss: bool, epoch: int = 0, tlb_hint: int` | DTLB response. The in-core MMU echoes the request's translation-epoch stamp unchanged on `epoch` (MMU §1.2). `epoch = 0` is the unstamped sentinel. Unstamped requests deliver 0. Unstamped requests skip the stale-generation discipline (MMU §3.9 step 4). `tlb_hint` is echoed by the in-core MMU, unchanged, from the request this response answers (MMU §1.9). The hint is the requester-supplied match datum of §1.1. `is_sq` is deliberately not carried. The DTLB interfaces are side-dedicated, so the arrival interface implies the side. The arrival side and the echoed `tlb_hint` form the §2 identity key that the §3.2 handler uses. The `tag` is unchanged. `ReqTagW` is untouched, and the hint is off-tag (§0). `miss = True` means a page walk is in progress. `fault` is a fault descriptor: `fault_code` (mcause 12/13/15 single-stage, 0x14–0x17 two-stage), `fault_addr` (mtval), `fault_addr2` (mtval2), `fault_inst` (htinst/mtinst). `fault_code != 0` means a translation fault. The in-core MMU emits at most one `dtlb_resp` per cycle (MMU §1.9). |

### 1.4 DTLBProbe → D-Cache: Speculative L1 Probe (CallerIfcCL)

| Signal | Width | Description |
|--------|-------|-------------|
| `dcache_va_probe_req(tag, vaddr)` | — | Speculative L1 probe with VA (cycle N, no refill). The live form carries no `memory_type`. The type is PA-derived at translation (§3.2 step 3), so the VA leg has no type to carry. The frozen `VAProbeReq` signature's VA-leg position is do-not-care (Block §3.1). |
| `dcache_va_probe_pa(tag, paddr, memory_type)` | — | PA for L1 tag comparison (cycle N+1, if the DTLB hits). The leg carries the §3.2 `classify()` result. |
| `dcache_va_probe_cancel(tag)` | — | Probe cancellation. The fault arm and the miss-recovery arm send this leg in place of a completing PA. Those two arms are the arms whose probe is cancelled. L1D frees the probe-track entry for `tag`. L1D synthesizes the §3.3 abort, `VAProbeResp(tag, hit=False, data=0)`. Exactly one completion exists for each accepted probe: this leg or `dcache_va_probe_pa`, never both. |

### 1.5 D-Cache → DTLBProbe: L1 Probe Response (CalleeIfcCL)

| Method | Args | Description |
|--------|------|-------------|
| `dcache_va_probe_resp` | `tag: int, hit: bool, data: int` | L1 probe result. `hit = True` means data is available. `hit = False` means an L1 miss (no data) on a translation-completed request. `hit = False` also carries the miss abort on a DTLB-missed request. §3.3 and §3.4 consume and discard the abort. Delivery width is `DcacheReadPorts` per cycle (Block I21). This block consumes responses at that rate. `translate_result` emits at the same rate. |

### 1.6 DTLBProbe → LSQ Parent: Translation Result (CallerIfcCL)

| Signal | Width | Description |
|--------|-------|-------------|
| `translate_result(tag, paddr, fault, l1_hit, l1_data, memory_type, tlb_hint)` | — | Translation and L1 probe result — seven fields. The `l1_hit` field is the probe hit indication only. The field supplies no load data. LoadUnit §3.8 speculation is its only consumer. `l1_data` is reserved. The field is carried. The field is produced from the probe response (§3.3). No block consumes the field. The field stays for the seven-field form. The hit does not gate the PA read. LoadUnit issues `dcache_load_pa_req` on the gate-passed path (LoadUnit §3.3 #3). `fault` is a fault descriptor. `fault_code != 0` means a translation fault. The `memory_type` field and the `tlb_hint` match datum are specified below. |

- **`memory_type`.** The field is the `classify(paddr, pbmt)` result. This block computes the result at translation time (§0). The field is valid whenever `fault` is None. The consumer's PA-access decision reads the field (the `isCacheable` predicate, Block §5). No probe-skip decision exists. On a fault arm the field carries no meaning. The consumer must not key on the field on a fault arm.
- **No era field exists.** No epoch field exists on either port. No consumer compares a generation. Freshness is structural. TLBI squash plus kill-then-drop governs in-flight responses (Block §6.7). The store side has no `xlate_epoch` spelling (PSQ §2).
- **`tlb_hint` is the per-request match datum.** The response echoes the `tlb_hint` that its request carried (§1.1). The hint is the response's own seventh field. The hint is distinct from `tag`. The hint has a width of its own: `IdxW(LRQSize)` on the load side and `n` bits on the store side (Block §2). The tag's limit stands at §1.1. `ReqTagW` is unchanged. The hint is off-tag (Block §2). The same value is called `tlb_hint_id` after the miss arm latches it (§3.1). On the store side the value is a transaction-table slot id (PSQ §1.3/§2). The `C_TM` wake predicate is `entry.tlb_hint_id == translate_result.tlb_hint`. The parent's carrier-(i) row matches by `tlb_hint`, never by `tag` (Parent §3.4). The echo reads the identity-keyed entry: the `state_in_flight[(is_sq, tlb_hint)]` slot of §2. Two in-flight requests that share one routing `tag` each echo their own request's fields. Neither request presents the other request's fields.

---

## 2. Internal State

| Variable | Type | Description |
|----------|------|-------------|
| `state_in_flight[(is_sq, tlb_hint)]` | dict | In-flight translations: `{vaddr, tid, cmd, tlb_hint, force_virt, probe_state, l1_hit, l1_data}`. The `probe_state` field records the presentation outcome (§3.1 step 3). The value is `issued`, `waiting`, or `dropped`. An issued probe holds an L1D probe-track entry. A waiting probe is a load-side probe that retries for an entry. A dropped probe never issues and synthesizes its result (§3.2 step 3) for each `(is_sq, tlb_hint)` key. The key is the requester identity, not the routing `tag`. `is_sq` is part of the key because the two hint namespaces are disjoint. Load hints are at most `LRQSize`, and store hints are at most `2^TLBTxnN`. The pair is unique for each in-flight request by construction. An LRQ entry is per-cflow. The entry stays held until its response lands and drops. A transaction slot is never shared. A full table retries instead of aliasing. `cmd` is the three-valued class that the request went out under (§1.1). `tlb_hint` is the requester-supplied match datum. The datum is latched at accept. The datum is echoed unchanged on every response for this request (§1.1, §1.6). |
| `state_pending_pa[(is_sq, tlb_hint)]` | dict | PA awaiting L1 tag comparison: `{paddr, fault, memory_type, miss}` for each `(is_sq, tlb_hint)` key. The key is the same identity key as the in-flight table. Two same-tag requests never overwrite each other's staged PA. |

This block never allocates a tag. The tag is requester-supplied routing.

## 3. Functionalities

### 3.1 `translate_req(tag, vaddr, tid, cmd, tlb_hint, force_virt = False)` — Translation + Speculative L1 Probe

1. Save the in-flight entry: `state_in_flight[(is_sq, tlb_hint)] = {vaddr, tid, cmd, tlb_hint, force_virt}`. The save keys on the request's identity pair `(is_sq, tlb_hint)`, not on its routing `tag`. The identity keying stands at §2. `tlb_hint` is the request's own field. The block latches the hint at accept (§1.1). The block echoes the hint on every response for this request (§1.6). **Hard assert:** the `(is_sq, tlb_hint)` slot is unoccupied at this write. A second `translate_req` under a key that is already in flight is a contract violation and trips the assert. The save never overwrites a live entry. The assert is the checkable form of the hold. The requester's id stays held until its response lands and drops. A live slot therefore never faces a legitimate overwrite.
2. Send the DTLB request: `dtlb_req(tag, vaddr, tid, cmd, tlb_hint, force_virt)`, in the full §1.2 form. The hint rides solely for the in-core MMU's echo on `dtlb_resp` (§1.3). `force_virt` keys the two-stage walk. The command class rides the request. The MMU applies `ld` / `st` / `atom_w` as the requester made it.
3. Present the speculative L1 probe under the presentation rule (§1.1). The L1D probe track holds `DcacheReadPorts` entries. Presentation arbitrates in each cycle. Waiting load probes present first, oldest first. This cycle's load-side requests present next. Store-side requests present last. Each grant sends `dcache_va_probe_req(tag, vaddr)` while a track entry is free. A grant marks the entry `probe_state = issued`. A load-side request that loses arbitration is not dropped. That request marks `probe_state = waiting`. The waiting probe retries at the head of each following cycle. Translation proceeds in parallel. A store-side request that loses arbitration marks `probe_state = dropped`. No `VAProbeReq` is ever sent for a dropped probe. No probe response is ever expected for a dropped probe. The dropped result synthesizes at translation completion (§3.2 step 3). Arbitration never delays `dtlb_req` (step 2).

**The miss arm.** When the DTLB reports `miss = True` (§3.2), this block emits no completing `translate_result`. The block holds the request in flight until the walk answers. The arm that this block exposes to the requester is `miss(tlb_hint_id)`, where

```text
tlb_hint_id := tlb_hint    # the requester-supplied hint of the request that missed
```

The miss arm has a producer. The id that the arm yields is a value that the returning `translate_result` carries back as its `tlb_hint` (§1.6): the same value, echoed. The id is the hint that the requester supplied, never the tag. The tag's limit stands at §1.1. LoadUnit §3.2 #4 latches this id at s1 and states that the encoding is DTLBProbeCL's. This passage is that encoding. The hint arrives on the request. The LRQ entry that stores the hint therefore holds `tlb_hint_id := lrq_idx` (LRQ §1.1/§3.2). The store side holds a transaction-table slot id (PSQ §1.3/§2). The miss arm emits no epoch. The `C_TM` wake compares no epoch (§0).

**The identity outlives the kill.** The requester's id is `lrq_idx` on the load side and a table slot on the store side. The id stays held until this request's response lands and drops. This block neither allocates nor frees the id. This block only echoes the id. A late response can name a recycled id's new holder. No generation tag exists to catch that alias. The id does not change on slot reuse. The hold closes that hazard.

### 3.2 `dtlb_resp(tag, paddr, fault, miss, tlb_hint)` — DTLB Response

**Key formation.** The handler forms this block's identity key as (arrival-interface side, echoed `tlb_hint`). The DTLB interfaces are side-dedicated. The arrival interface supplies the `is_sq` half. The response's own `tlb_hint` field (§1.3) supplies the other half. The pair is the §2 `(is_sq, tlb_hint)` key. The key selects the `state_in_flight` entry that every arm below reads. The key also keys the `state_pending_pa` save in step 3. No tag decode exists. No tag-to-entry map exists. Two same-tag requests are therefore answered independently.

1. If `miss = True`: a page walk is in progress. Keep the entry in flight. Wait for the re-response. Surface the miss arm to the requester (§3.1).
2. If `fault != 0`: the translation faults. `classify()` is not reached, because no valid `paddr` exists. Send `translate_result(tag, paddr=0, fault, l1_hit=False, l1_data=0, memory_type, tlb_hint)` to the parent. The parked speculative probe completes by `dcache_va_probe_cancel(tag)`. No `dcache_va_probe_pa` is ever sent for a cancelled probe. The cancel leg exists only for `probe_state = issued`. A dropped probe was never presented. A waiting probe withdraws by clearing its waiting state. Neither form sends a cancel. Neither form expects an abort response. The §3.3 exception consumes and discards the L1D-synthesized abort response (the `l1_cancelled` drop path). A PTE that carries PBMT=11 (reserved) surfaces as `fault != 0` on this arm. The in-core MMU raises the fault while it holds the PTE. Walker faults are delivered as responses, with no fill (MMU §3.8). The fault rises before translation completes. `dtlb_resp` carries no `pbmt` field, so no downstream stage can raise this fault. `classify()` is never reached for 11 and gains no fault return. The `memory_type` position on this fault send is do-not-care. No classifier output exists on this arm. `dtlb_resp` carries no `memory_type` input. Per §1.6 the field is valid only when `fault` is None, so no consumer may key on it.
3. If `miss = False` and `fault = 0`: the translation is complete.
   - Run `classify(paddr, pbmt)`. Block §5 owns the encoding and the precedence. This block owns the call. Stage `memory_type` on the response.
   - If `probe_state = issued`: send the PA for tag comparison, `dcache_va_probe_pa(tag, paddr, memory_type)`.
   - If `probe_state = dropped`: no PA leg exists and no probe response exists. Synthesize the result here. Send `translate_result(tag, paddr, fault=0, l1_hit=False, l1_data=0, memory_type, tlb_hint)` to the parent.
   - If `probe_state = waiting`: stage the PA and send no result yet. The `VAProbeReq` issues when presentation grants (§3.1 step 3). The staged PA follows as `dcache_va_probe_pa` in the next cycle. §3.3 then completes the request in the ordinary form.
   - Save the PA: `state_pending_pa[(is_sq, tlb_hint)] = {paddr, fault, memory_type}`, under the same identity key as §2.

Every response for a request carries that request's `tlb_hint`. The hint is fixed at accept, not at arrival. A returning response is therefore attributable to the one requester that asked. A squashed pass response drops for the consumers' structural reasons, not by anything this block carries (Block §6.7). On this leg the attribution is mechanical. The response's echoed `tlb_hint` and its arrival interface form the key. The key selects the in-flight entry. The hint that a response carries is its own request's by construction, not by tag lookup.

### 3.3 `dcache_va_probe_resp(tag, hit, data)` — L1 Probe Response

**Probe-pair completion invariant.** Every accepted `VAProbeReq` completes exactly once. A dropped excess store probe is never presented (§3.1 step 3). A dropped probe creates no pair and expects no response. A dropped probe does not enter the attribution stream below. Its one result is the §3.2 step 3 synthesis. A waiting load probe enters the stream only at grant. Every `translate_req` receives exactly one completing `translate_result`. The miss arm interim aside, one arm produces that result. The arms are probe response, dropped synthesis, the fault arm, and walk completion. The completion is `dcache_va_probe_pa` when the translation lands and the probe is live (§3.2 step 3). The completion is `dcache_va_probe_cancel` when the probe is cancelled (the fault arm, §3.2 step 2, and the miss-recovery arm, §3.4 step 4). A cancelled probe receives no PA ever. L1D frees the parked probe-track entry on the cancel. L1D synthesizes the `hit = False` abort response. The exception below consumes and discards that response.

**Attribution.** The probe channel is strictly in-order. Every probe receives exactly one response. No transaction id and no hint rides any probe signature. On a DTLB hit, the response is the real tag-comparison result. L1D delivers that result at the exact configured hit latency, after the PA leg (`dcache_va_probe_pa`, §3.2 step 3) is sent. On a DTLB miss, the response is the abort: `hit = False`, because no PA ever arrives for comparison (§3.4 step 2). L1D synthesizes the abort when the `dcache_va_probe_cancel` leg completes the cancelled probe. The producer's `l1_cancelled` drop path consumes and discards the abort. Responses are consumed in issue order. Each response completes the channel's oldest outstanding issued probed request. Dropped and waiting entries hold no place in this stream. The `translate_result` that the response emits reads `paddr` and `memory_type` from that request's `state_pending_pa` slot. The result reads `tlb_hint` from that request's `state_in_flight` entry (§2). The response's own `tag` is routing only and selects nothing. One response for each probe keeps the in-order stream synchronized. No timeout exists on this channel.

1. If `hit = True`: L1 hit. Send `translate_result(tag, paddr, fault=0, l1_hit=True, l1_data=data, memory_type, tlb_hint)` to the parent.
2. If `hit = False`: L1 miss. Send `translate_result(tag, paddr, fault=0, l1_hit=False, l1_data=0, memory_type, tlb_hint)` to the parent.
   - **Exception:** if the oldest outstanding request's translation missed, this `hit = False` is the miss abort, not an L1 miss. No `dcache_va_probe_pa` was ever sent for that request. Its entry remains in flight and waits for the walk. This block consumes the abort in order and discards it. This block emits no `translate_result` for it. That request completes later via the walk (§3.4 step 4's synthesized result, `l1_hit = False`).

**Result output.** `translate_result` is a multi-slot output. The output holds at least `DTLBPorts` pending result slots in each cycle (Block §3.1). When more results contend than slots exist, DTLB fault and miss-recovery results take slots before deferred L1 results. A deferred L1 result stays latched in its entry (`l1_result_ready`). The deferred result drains when a slot frees. The mechanism delays a result. The mechanism never drops a result. The slot count is taken against the `DTLBPorts` width (§1.1).

### 3.4 DTLB Miss Recovery

If the DTLB misses, a multi-cycle page walk runs:

1. The L1 probe cannot complete. No PA exists at cycle N+1 for tag comparison. The comparison never runs.
2. The parked probe pair completes by `dcache_va_probe_cancel(tag)`, sent from this miss-recovery arm. No PA is ever sent (§3.3). The cancel leg is sent only for `probe_state = issued`. A dropped probe has no pair to complete. A waiting probe withdraws by clearing its waiting state. Neither form expects an abort response. The abort's consumption stands at §3.3. The abort's synthesis stands at §1.4. No `translate_result` is emitted for the abort. Every probe receives exactly one response. No timeout exists.
3. The requester holds `tlb_hint_id = tlb_hint` from the miss arm (§3.1). The requester waits on the per-request match.
4. When the DTLB returns the PA: send `translate_result(tag, paddr, fault=0, l1_hit=False, l1_data=0, memory_type, tlb_hint)`. The returning `tlb_hint` is the hint that this request went out with. That hint satisfies the waiter's predicate. The waiter still holds that id. No kill in the interim recycles the waiter's slot or entry. The match therefore cannot land on a recycled identity. For any one request the sends are phase-sequential. The miss abort is discarded with no result (§3.3). This walk-completion result is that request's only result. The result is emitted strictly after the miss arm initiates the walk. No same-request arbitration is needed.

### 3.5 Walk-Drain Signal — Name and State

The walk-drain signal is `tlb_walk_drain(tid)`.

| Aspect | Statement |
|---|---|
| **Definition** | A one-cycle event. The event rises when `tid`'s outstanding-`translate_req` set becomes empty. In that cycle, the thread's last unanswered `translate_req` receives its `translate_result`. After that cycle, every DTLB walk of the thread is drained. The predicate is: no outstanding `translate_req` of `tid` is unanswered. The predicate is evaluated on the transition to empty. The event is not published as a level. |
| **Producer** | The parent produces the event. The parent forms it from its per-tid outstanding-`translate_req` aggregation: the `tlb_walk_done[tid]` publication (Parent §3.4 carrier (ii), §1.2a W16). The aggregation advances no counter. No epoch counter exists. This block does not drive the event. This block's `state_in_flight` table, keyed `(is_sq, tlb_hint)` (§2), is the DTLB-side view of the same fact. |
| **Effect** | On each `tlb_walk_drain(tid)`, the parent republishes the level `tlb_walk_done[tid]`. That level is the outstanding-set-empty quantity. The parent advances nothing else. No epoch counter exists. No era exists. No aliasing question arises. |
| **Consumers** | No consumer reads this event to re-arm an entry. TLBI squashes all uncommitted instructions of the tid (Block §6.7). `C_TM` is not a consumer (§0). |
| **Not the same as `tlb_walk_done`** | `tlb_walk_drain` is the event. `tlb_walk_done[tid]` is the level that the event republishes. The level is the outstanding-set-empty quantity only. The single old name split into this level plus the per-request `tlb_hint` match. The two survivors are distinct signals. |

---

## 4. Timing

| Scenario | Latency |
|----------|---------|
| DTLB hit + L1 hit | 1 cycle (DTLB_CYCLES, parallel access) |
| DTLB hit + L1 miss | 1 cycle + L2 latency |
| DTLB miss | DTLB_miss_latency + 1 cycle (re-issue) |

---

## 5. Simplifications and Explicitly Out of Scope

- **`DTLBPorts` is a true per-cycle service width.** The service rule, the bound, and the census stand at §1.1. The sharing is three-way: LQ demand, SQ demand and re-translation, and eager scans.
- A DTLB miss is modeled as a multi-cycle latency. No page walk FSM exists.
