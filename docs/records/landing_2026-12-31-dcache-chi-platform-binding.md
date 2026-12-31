---
kind: landing
date: 2026-12-31
topic: dcache-chi-platform-binding
queue-id: B3
blocks: [PL2]
supersedes: []
---

# DCache CHI platform binding landing

Baseline f98744c. This landing is uncommitted. No push
occurs in this landing. Block-level tests only run.
Core-level tests do not run.

## Binding form

The platform binding is one value. The value carries
the local node, the home node, the link credit cap,
and the link widths. The widths are the node ID width,
the transaction ID width, the DBID width, and the
physical address width. The production widths are
7, 10, 10, and 50 bits. The default binding is local
node 1, home node 0, cap 8, and production widths.

Validation refuses an illegal width set. The node
width is 1 to 11 bits. The transaction and DBID
widths are 8 to 12 bits. The address width is 32 to
52 bits. Each packed flit must fit its word budget.
Validation also refuses a node outside the node
width, a local node equal to the home node, and a
cap outside 1 to 8. A refusal changes no state.

## Wire behavior

Each flit form encodes and decodes under a width
set. The plain encode and decode forms use the
production widths. The plain forms keep the old
packed words. A field outside the bound width
refuses. No field truncates.

A DVM snoop needs a transaction width of 10 bits
or more. A narrower width refuses the DVM flit
with a named error. The refusal applies to encode
and to decode.

The wire adapter holds the bound widths. A binding
installs only while the link is down and idle. An
install during traffic refuses and keeps the old
binding. The install sets the nodes, the cap, and
the widths as one unit. The install resets the
credit bank. The legacy tuple config form stays.
The legacy form uses production widths and keeps
the cap clamp. The legacy form now refuses a local
node equal to the home node.

All wire encode and decode sites use the bound
widths. The transaction allocator masks IDs to the
bound transaction width. The allocator never reuses
a live ID. Issue refuses a target node outside the
bound node width. Issue refuses an address outside
the bound address width. A snoop response that
does not fit the bound widths refuses counted. The
snoop slot stays live.

## Home and endpoint behavior

The snoop port accepts a platform binding. The
port applies the binding through the wire adapter.
An error counts in the wire error log. The port
shows the bound platform value as state.

An endpoint range must home inside the bound node
width. The port refuses a range outside the width.
The port counts the refusal. The range does not
reach PL2. The endpoint map install form also
checks the home node and the range limit against
a width set.

The home responder holds bound widths. The home
sends one platform binding at link setup. The
tuple config form stays bound but sends nothing.
The home decodes requests under the bound widths.
The home encodes responses under the bound widths.
The DBID allocator wraps inside the bound DBID
width. A request to a wrong home node refuses
counted and gets no answer. A request from a wrong
source node refuses counted and gets no answer.

## Verification

New block tests cover the three parts. The widths
test has 7 tests. The wire test has 4 tests. The
home test has 1 test. A narrow binding with node
width 5, transaction width 8, DBID width 8, and
address width 40 runs end to end at block level.
Adjacent CHI wire, transaction issue, link
deactivation, and NC endpoint tests pass. The
targeted total is 45 tests passed and 0 failed.

## Residue

B3 stays open. The composed concurrent random test
does not exist. The maintenance port serialization
and the stored READY and REPLAY phases stay open.
The cflow_hint namespace residue stays open. The
neighbour rows stay open. The demand stash head of
line item and the parity fixture item stay in
PL2-5. The 128-slot wire table and the config caps
landed in earlier slices.
