"""TC-13 through TC-15 packing diagnostic. Run with the same Spike logs as trace_delivery.py.

Ideal ready trace stream, no FT issue/validation, miss, or handoff model.
Each data read is (instruction count, directory bank, second half flag).
"""
from pathlib import Path
import sys

from bac_fetch_pairs import region, targets


def reads(path):
    owners = [i for i, ft in enumerate(targets(path)) for _ in range(ft.n)]
    pcs = [pc for pc, _ in region(path)]
    assert len(owners) == len(pcs)
    pos = 0
    while pos < len(pcs):
        start = pos
        bank = (pcs[start] >> 5) & 3
        for offset in (0, 8):
            if pos == len(pcs) or pos != start + offset:
                break
            first = pos
            while pos < min(len(pcs), first + 8) and owners[pos] - owners[first] < 2:
                pos += 1
            yield pos - first, bank, bool(offset)


def cycles(stream, capacity, mode):
    """Use cycle-entry free space. A second read never delays a legal first read."""
    assert capacity >= 16 and mode in ('single', 'same', 'independent')
    pos = queued = elapsed = 0
    while pos < len(stream) or queued:
        free = capacity - queued
        queued = max(0, queued - 8)
        elapsed += 1
        if pos == len(stream) or stream[pos][0] > free:
            continue
        size, bank, _ = stream[pos]
        queued += size
        pos += 1
        if mode == 'single' or pos == len(stream):
            continue
        following, other_bank, second_half = stream[pos]
        if second_half or (mode == 'independent' and bank != other_bank):
            if size + following <= free:
                queued += following
                pos += 1
    return elapsed


def row_cycles(stream, capacity, read_rows):
    """Same-entry reads. Each bank owns a row until its last lane drains."""
    assert capacity >= 16 and capacity % 8 == 0 and 1 <= read_rows <= capacity // 8
    pos = elapsed = 0
    rows = []
    while pos < len(stream) or rows:
        free = capacity // 8 - len(rows)
        elapsed += 1
        left = 8
        for _ in range(min(read_rows, len(rows))):
            take = min(left, rows[0])
            rows[0] -= take
            left -= take
            if not rows[0]:
                rows.pop(0)
            if not left:
                break
        for i in range(min(2, free)):
            if pos == len(stream) or (i and not stream[pos][2]):
                break
            rows.append(stream[pos][0])
            pos += 1
    return elapsed


if __name__ == '__main__':
    streams = [list(reads(Path(name))) for name in sys.argv[1:]]
    total = sum(n for s in streams for n, _, _ in s)
    if not total:
        raise SystemExit('Pass one or more Spike commit logs')
    print('Instructions', total, 'reads', sum(map(len, streams)))
    print('Short reads', sum(n < 8 for s in streams for n, _, _ in s))
    for capacity in (16, 24, 32, 40):
        for mode in ('single', 'same', 'independent'):
            elapsed = sum(cycles(s, capacity, mode) for s in streams)
            print(capacity, mode, elapsed, round(total / elapsed, 3))

    for read_rows in (1, 2, 3, 4):
        elapsed = sum(row_cycles(s, 32, read_rows) for s in streams)
        print('32 row FIFO', read_rows, elapsed, round(total / elapsed, 3))
