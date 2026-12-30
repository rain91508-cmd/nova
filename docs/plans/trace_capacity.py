"""TC-30. Exact candidate reuse under constrained set and per-PC placement."""
from collections import Counter
from pathlib import Path
import sys

from trace_start_study import candidates, trace_end


def streams(path):
    insts, first, last, split, greedy, starts = candidates(path)
    paths = {}
    output = {'greedy': [], 'all': []}
    for i in sorted(greedy | starts):
        j = trace_end(first, last, split, i)
        seq = tuple(insts[i:j])
        item = (seq[0][0], paths.setdefault(seq, len(paths)), len(seq))
        output['all'].append(item)
        if i in greedy:
            output['greedy'].append(item)
    return output


def placement(pc, rows):
    # TC-12 four tag banks. Fold the halfword offset into the row within a bank.
    bank = (pc >> 5) & 3
    row = ((pc >> 7) ^ ((pc >> 1) & 15)) & (rows - 1)
    return 4 * row + bank


def replay(stream, entries, ways=4, variants=2, *, observations=None):
    """Immediate reference update. Count exact repeats and the cause of each eviction."""
    assert 1 <= variants <= ways and entries % (4 * ways) == 0
    rows = entries // (4 * ways)
    assert rows > 0 and rows & (rows - 1) == 0
    sets = [[] for _ in range(4 * rows)]
    stats = Counter()
    for item in stream:
        pc, _, lanes = item
        line = sets[placement(pc, rows)]
        stats['lookups'] += 1
        stats['lanes'] += lanes
        if observations is not None:
            observations.append(item in line)
        if item in line:
            stats['hits'] += 1
            stats['reused_lanes'] += lanes
            line.remove(item)
        else:
            same = [i for i, other in enumerate(line) if other[0] == pc]
            if len(same) == variants:
                line.pop(same[0])
                stats['variant_evictions'] += 1
            elif len(line) == ways:
                line.pop(0)
                stats['set_evictions'] += 1
        line.append(item)
    return stats


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('Pass one or more Spike commit logs')
    regions = [streams(Path(p)) for p in sys.argv[1:]]
    for mode in ('greedy', 'all'):
        for size, ways, variants in ((32,4,2),(64,4,2),(128,4,2),(256,4,2),
                                     (128,2,2),(128,8,2),(128,4,1),(128,4,4)):
            parts = [replay(r[mode], size, ways, variants) for r in regions]
            s = sum(parts, Counter())
            print(mode, size, ways, variants, s['hits'], s['lookups'],
                  round(100*s['hits']/s['lookups'], 3), 'set/variant evictions',
                  s['set_evictions'], s['variant_evictions'], flush=True)
