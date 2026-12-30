"""TC-22 candidate formation cost on the Spike regions. No capacity or hit model."""
from collections import Counter
from pathlib import Path
import sys

from bac_fetch_pairs import region, targets


def trace_end(first, last, page_split, start):
    """Exclusive end. Count both FT owners of a straddling instruction."""
    pos = start
    for _ in range(2):
        if pos == len(first):
            break
        base = first[pos]
        limit = pos + 8
        while pos < min(limit, len(first)):
            if page_split[pos] or last[pos] - base >= 2:
                return pos
            pos += 1
    return pos


def candidates(path):
    fts = list(targets(path))
    insts = list(region(path))
    last = [i for i, ft in enumerate(fts) for _ in range(ft.n)]
    assert len(last) == len(insts)
    first = [ft - int(pc % 32 == 30 and word & 3 == 3)
             for ft, (pc, word) in zip(last, insts)]
    page_split = [pc % 4096 == 4094 and word & 3 == 3 for pc, word in insts]
    starts = {i for i, (pc, _) in enumerate(insts)
              if pc == fts[first[i]].start and not page_split[i]}
    greedy = set()
    i = 0
    while i < len(insts):
        if page_split[i]:
            i += 1
            while i < len(insts) and i not in starts:
                i += 1
            continue
        greedy.add(i)
        i = trace_end(first, last, page_split, i)
    return insts, first, last, page_split, greedy, starts


def study(path):
    insts, first, last, page_split, greedy, starts = candidates(path)
    stats = Counter()
    for label, offsets in [('greedy', greedy), ('all', greedy | starts)]:
        sequences = set()
        for i in offsets:
            j = trace_end(first, last, page_split, i)
            assert i < j <= i + 16
            sequences.add(tuple(insts[i:j]))
            stats[label, 'lanes'] += j - i
        stats[label, 'candidates'] = len(offsets)
        stats[label, 'distinct'] = len(sequences)
    return stats


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('Pass one or more Spike commit logs')
    counts = sum((study(Path(p)) for p in sys.argv[1:]), Counter())
    for mode in ('greedy', 'all'):
        print(mode, {key: counts[mode, key] for key in ('candidates','lanes','distinct')})
