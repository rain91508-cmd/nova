"""Correct-path trace opportunity and isolated Rename service study. See trace-delivery.md."""

import csv
import itertools
import sys
from pathlib import Path

from bac_fetch_direction import MODES, study
from bac_fetch_pairs import control, region, targets


def scalar(word):
    """Encoding filter for these benchmark logs, not an ISA legality check."""
    if word & 3 == 3:
        return word & 127 in (0x03, 0x23, 0x63, 0x6F) or (
            word & 127 in (0x13, 0x1B, 0x33, 0x3B, 0x17, 0x37) and word & 0xF80 != 0
        )
    return (
        word != 1
        and control(word) not in ("return", "icall", "indirect")
        and not (word & 3 in (0, 2) and word >> 13 in (1, 5))
    )


def key(a, b, eligible):
    if (
        not eligible
        or a.split
        or b.split
        or not a.n
        or not b.n
        or a.n + b.n > 8
        or a.taken not in ("cond", "jump", "call")
        or a.target != b.start
        or a.end == b.start
        or a.start >> 12 != b.start >> 12
        or b.taken not in (None, "cond", "jump", "call")
        or a.taken == b.taken == "call"
        or max(a.cond, b.cond) > 1
        or (not b.taken and b.end != (b.start & ~31) + 32)
    ):
        return None
    return tuple((f.start, f.end, f.first_cond, f.taken, f.target) for f in (a, b))


def lookup(keys, sets=32, delay=16):
    """Probe every FT. Insert prior observations after a fixed FT distance."""
    assert sets > 0 and not sets & (sets - 1) and delay > 0
    cache = [{} for _ in range(sets)]

    def bucket(k):
        pc = k[0][0]
        return cache[((pc >> 1) ^ (pc >> 6)) & (sets - 1)]

    hits = set()
    for i, k in enumerate(keys):
        if i >= delay and (old := keys[i - delay]) is not None:
            row = bucket(old)
            if old not in row:
                if len(row) == 2:
                    del row[next(iter(row))]
                row[old] = True
        if k is not None and k in bucket(k):
            row = bucket(k)
            row[k] = row.pop(k)
            hits.add(i)
    return hits


def bundle(controls, pos, end, interval, busy, mode):
    """Return next index, interval and save interlock after one Rename cycle."""
    stop = mode in ("c5", "pipelined")
    if busy:
        interval = 0
    saves = 0
    for i in range(pos, min(pos + 8, end)):
        if controls[i] or interval >= 16:
            if (mode == "c5" and busy) or saves == (2 if mode == "prefix2" else 1):
                break
            saves += 1
            interval = 0
            pos += 1
            if stop:
                break
        else:
            pos += 1
            interval += 1
    return pos, interval, bool(saves and stop)


def rename(controls, mode):
    pos = cycles = interval = 0
    busy = False
    while pos < len(controls):
        pos, interval, busy = bundle(controls, pos, len(controls), interval, busy, mode)
        cycles += 1
    return cycles


INT, BRANCH, FP, LOAD, STORE = range(5)


def cluster(word):
    """Approximate class for single-hart scalar benchmark instructions only."""
    if control(word):
        return BRANCH
    if word & 3 != 3:
        form = word >> 13
        if word & 3 in (0, 2):
            if form in (1, 2, 3):
                return LOAD
            if form in (5, 6, 7):
                return STORE
        return INT
    op = word & 127
    if op in (0x03, 0x07):
        return LOAD
    if op in (0x23, 0x27):
        return STORE
    if op in (0x43, 0x47, 0x4B, 0x4F, 0x53):
        return FP
    return INT


class Dispatch:
    """Optimistic independent issue, no register or memory dependencies."""

    def __init__(self, kinds, partial=False, capacity=16):
        assert capacity >= 16
        self.kinds = kinds
        self.partial = partial
        self.capacity = capacity
        self.pos = 0
        self.iq = [0] * 5

    def credit(self, renamed):
        space = self.capacity - (renamed - self.pos)
        assert 0 <= space <= self.capacity
        return min(8, space) if self.partial or space >= 8 else 0

    def step(self, renamed):
        # Pre-edge IQ space. Store address and data drain together.
        q = self.iq
        ld = st = 0
        before = q.copy()
        for k in self.kinds[self.pos : min(renamed, self.pos + 8)]:
            if k in (LOAD, STORE):
                if (k == LOAD and ld == 4) or (k == STORE and st == 4):
                    break
                if q[LOAD] + 2 * q[STORE] + 1 + int(k == STORE) > 12:
                    break
                ld += k == LOAD
                st += k == STORE
            elif q[k] >= (24, 8, 12)[k]:
                break
            q[k] += 1
            self.pos += 1
        for i, width in enumerate((4, 2, 2, 3, 2)):
            q[i] -= min(before[i], width)


def service(fts, pairs, hits, *, banked=False, switch=0, controls=None, mode="c5", dispatch=None):
    """Optimistic one-step service. 16 ready FT slots, optional 16-lane delivery FIFO."""
    head = produced = cycle = used = covered = switches = 0
    sent = consumed = interval = left = 0
    busy = False
    prior = reserved = None
    while head < len(fts) or consumed < sent or (dispatch and dispatch.pos < consumed):
        assert cycle <= 40 * len(fts) + 10
        free = 16 - (sent - consumed)
        if controls is not None:
            credit = dispatch.credit(consumed) if dispatch else 8
            if credit:
                consumed, interval, busy = bundle(
                    controls, consumed, min(sent, consumed + credit), interval, busy, mode
                )
            if dispatch:
                dispatch.step(consumed)
        old_head = head
        if head < produced:
            a = fts[head]
            both = not left and head + 1 < produced
            hit = both and head in hits
            dual = False
            if both and banked:
                b = fts[head + 1]
                dual = (
                    not a.split
                    and not b.split
                    and a.n + b.n <= 8
                    and (a.target if a.taken else a.end) == b.start
                    and bool((a.start ^ b.start) & 32)
                    and a.start >> 12 == b.start >> 12
                )
            if reserved is not None:
                hit, dual = reserved
            size = min(8, left or a.n) + (fts[head + 1].n if hit or dual else 0)
            if size <= free:
                change = prior is not None and hit != prior
                switches += int(change)
                prior = hit
                if change and switch:
                    reserved = hit, dual
                else:
                    reserved = None
                    if hit:
                        covered += size
                        used += 1
                    sent += size
                    left = max(0, (left or a.n) - 8)
                    if not left:
                        head += 2 if hit or dual else 1
        if produced < len(fts):
            group = 2 if produced in pairs else 1
            if produced - old_head + group <= 16:
                produced += group
        if controls is None:
            consumed = sent
        cycle += 1
    assert sent == sum(f.n for f in fts) and produced == head == len(fts)
    if controls is not None:
        assert consumed == len(controls)
    return cycle, used, covered, switches


def report(path):
    records = list(region(path))
    fts = list(targets(path))
    assert sum(f.n for f in fts) == len(records)
    allowed = []
    pos = 0
    for f in fts:
        allowed.append(all(scalar(w) for _, w in records[pos : pos + f.n]))
        pos += f.n
    keys = [
        key(a, b, allowed[i] and allowed[i + 1]) for i, (a, b) in enumerate(itertools.pairwise(fts))
    ]
    pairs = set()
    study(fts, pair_starts=pairs, **MODES["D-strict"])
    hits = lookup(keys)
    n = len(records)
    kinds = [control(w) for _, w in records]
    ctrl = [k is not None for k in kinds]
    skip_direct = [k not in (None, "jump", "call") for k in kinds]
    scalar_cycles = service(fts, pairs, set())[0]
    tc, used, covered, changes = service(fts, pairs, hits)
    opportunity = service(fts, pairs, {i for i, k in enumerate(keys) if k is not None})[1]
    combined = [
        service(fts, pairs, h, controls=ctrl, mode=m, banked=bank)[0]
        for m in ("c5", "prefix1", "prefix2")
        for h, bank in ((set(), False), (hits, False), (set(), True), (hits, True))
    ]
    kinds = [cluster(w) for _, w in records]
    dispatched = [
        service(
            fts, pairs, h, controls=ctrl, mode=m, banked=bank, dispatch=Dispatch(kinds, partial)
        )[0]
        for m in ("c5", "pipelined", "prefix1", "prefix2")
        for h, bank, partial in (
            (set(), False, False),
            (hits, False, False),
            (set(), True, False),
            (hits, True, False),
            (set(), True, True),
        )
    ]
    return [
        path.stem,
        n,
        len(fts),
        len(pairs),
        opportunity,
        used,
        covered,
        changes,
        scalar_cycles,
        tc,
        service(fts, pairs, hits, switch=1)[0],
        service(fts, pairs, set(), banked=True)[0],
        service(fts, pairs, hits, banked=True)[0],
        service(fts, set(), hits)[1],
        service(fts, pairs, lookup(keys, 8))[1],
        service(fts, pairs, lookup(keys, 128))[1],
        *[rename(ctrl, m) for m in ("c5", "pipelined", "prefix1", "prefix2")],
        rename(skip_direct, "c5"),
        *combined,
        *dispatched,
    ]


if __name__ == "__main__":
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(
        [
            "kernel",
            "insns",
            "fts",
            "pairs",
            "eligible_used",
            "hits",
            "hit_insns",
            "switches",
            "scalar",
            "tc",
            "tc_switch",
            "banked",
            "banked_tc",
            "single_pred_hits",
            "hits16",
            "hits256",
            "c5",
            "c5_pipelined",
            "prefix1",
            "prefix2",
            "skip_direct",
        ]
        + [
            m + "_" + src
            for m in ("c5", "p1", "p2")
            for src in ("scalar", "tc", "banked", "banked_tc")
        ]
        + [
            "disp_" + m + "_" + src
            for m in ("c5", "pipe", "p1", "p2")
            for src in ("scalar", "tc", "banked", "banked_tc", "banked_partial")
        ]
    )
    for path in sys.argv[1:]:
        writer.writerow(report(Path(path)))
