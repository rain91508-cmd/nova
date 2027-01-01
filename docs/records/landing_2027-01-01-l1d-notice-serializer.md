---
kind: landing
date: 2027-01-01
topic: l1d-notice-serializer
queue-id: LSQ-47
blocks: [L1DCache, PL2, LSQv2_LoadQueueRAR, LSQv2_Block]
supersedes: []
---

# L1D notice serializer: CacheCtrl consolidates and serializes release events

Human-ruled 2027-01-01, round-3
residue L1D notice rate, option (a),
in the user's words: let the data
cache consolidate and serialize the
events to send to the LSQ. Baseline
Nova ad23f94 plus the uncommitted
echo-hold kill settlement (LSQ-45)
and generation admission order
(LSQ-46) landings. Uncommitted at
landing. This landing states the
serializer contract that the code
already implements. It changes no
mechanism and no interface width.

## The problem, with context

RAR is the read-after-read order
check. A younger load can read a
line first. The line can then leave
L1. An older load can read the
refilled line later and see newer
data. RAR detects this sequence.
Each load registers the line it
read. A line-departure event marks
matching registrations released. If
the older load then finds a younger
released registration, the machine
flushes everything younger than the
older load. The same event clears
the LR/SC reservation when it names
the reserved line.

A dropped event is therefore a
correctness hole. RAR never marks.
The older load keeps newer data and
the younger load keeps older data.
No flush repairs the pair. RAR
cannot detect the drop.

Two sources produce the event. A
resident line departure produces an
L1DCache notice: replacement,
invalidation, flush, or a snoop
removal. An external invalidation
of an absent line produces no L1D
notice. PL2 supplies that event
itself. Exactly one event must
reach the LSQ for each external
invalidation, resident or absent.

The LSQ boundary accepts one event
in each cycle. Coincident departures
must therefore serialize. Before
this landing, the LSQ side stated
that duty, but the producer side
did not state queue depths, queue
order, full behavior, or the exact
acknowledgment point. RAR and Block
text also named the testbench
injector as producer until PL2
exists. That text was stale.

## The contract

L1DCache holds a departure notice
queue, `EvictNotifyQueueDepth`
deep, default 4. One cycle stages
at most `EvictStageCap` coincident
departures, default 3, from the
staged fill, the command slot and
the snoop slot. An operation
reserves notice space before it
removes a line. The queue presents
the oldest notice first, at most
one notice in each cycle on
`evict_notify`. CacheCtrl
backpressures that port when its
release queue has no room. A
refused notice stays queued with a
stable payload. No notice drops.

Full behavior is per source. A fill
that would evict without notice
space suppresses and installs
nothing. A snoop that would remove
without notice space defers and
the line stays resident. A command
that would remove without notice
space waits. Each form trades
progress for exactly-once delivery.

CacheCtrl consolidates both sources
into one release queue,
`ReleaseQueueDepth` deep, default
8, a power of two of at least 2.
Each source transfers at most one
event in each cycle. CacheCtrl
backpressures a source when the
queue has no room. The queue
presents events to the LSQ in queue
order, at most one in each cycle.
When both sources present in one
cycle, the departure notice enters
before the absent-line event.

A snoop event returns `release_ack`
only after the LSQ accepts the
event. CacheCtrl holds the
acknowledgment until PL2 accepts
it. PL2 completes the external
operation only after that
acceptance. A plain departure
carries the no-acknowledgment
identity and returns no
acknowledgment. Acknowledgment on
CacheCtrl enqueue was rejected: PL2
could complete and new data could
become visible before RAR marking
and reservation clear reach the LSQ.

Acceptance is not mark visibility.
The RAR mark registers at
acceptance and is visible to
queries in the next cycle. A
registration born in the acceptance
cycle takes the born-released fold.

Queue depths are throughput values.
Sustained departures above one in
each cycle fill the queues and
backpressure fills, snoops and
commands. Widening the LSQ boundary
was not adopted. No common-case
producer sustains more than one
departure in each cycle, and a wider
boundary costs permanent interface
and marking width for a burst.

## Sites

L1DCache 1.15, 2.6, 3.7 and the
parameter table in 7 state the
notice rate, queue, staging cap and
full behavior. PL2 5.4 states the
CacheCtrl release queue, source
order, backpressure and
acknowledgment. RAR 0 and 1.1 and
Block 3.2 name CacheCtrl as the
producer and keep the testbench
injector as the stand-in without a
cache hierarchy. Queue rows L1D-2
and PL2-2 narrow: the release FIFO
contract is landed; a CacheCtrl
block spec for the command path
remains absent.

## Judgment calls, flagged strikeable

Parameter names
`EvictNotifyQueueDepth`,
`EvictStageCap` and
`ReleaseQueueDepth` name the code
constants `L1D_EVICT_Q_DEPTH = 4`,
`L1D_EVICT_STAGE_CAP = 3` and
`RELEASE_Q_DEPTH = 8`. The contract
stands in L1DCache and PL2 text
rather than a new CacheCtrl spec
file, because the command-path
CacheCtrl spec remains its own open
residue. Same-cycle source order,
notice before absent-line event,
ratifies the code enqueue order.

## Residue

Code conformance is not owed for a
new mechanism. The code already
implements this serializer.
Qualification owed: coincident
departure burst serialization,
queue-full fill suppression, snoop
deferral, command wait, same-cycle
source order, exactly-once resident
and absent external invalidation,
acknowledgment only after LSQ
acceptance, and mark visibility in
the cycle after acceptance.

## Clarity audit expansion (second audit)

PL2 §5.4 now states the port edges in one place.
L1D `evict_notify` and PL2 absent-line source are each
valid-ready at most once in each cycle. CacheCtrl presents
at most one `snoop_inv` in each cycle. LSQ address is
`line_addr`. `space` does not enter matching. Plain
departure owes no ack. Snoop ack returns only after LSQ
acceptance, at most once in each cycle, in acceptance
order, held stable until PL2 accepts. LSQ acceptance
frees the release entry.

Residue needing ruling or code confirmation: `snoop_id`
width and no-ack encoding; `is_resp` values by event class;
ack FIFO depth and stall form; same-cycle queue accounting
and bypass; coincident departure admission priority and
merged-cause identity; exhaustive departure-cause table
including store CBO; fill reservation state machine;
resident/absent races; starvation fairness; parameter
legal ranges; reset ownership of queued events and acks.
