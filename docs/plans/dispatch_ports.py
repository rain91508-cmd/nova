"""TC-28/29. Ordered IQ insertion through TC-27 C, with per-cycle write limits."""
from collections import Counter
from pathlib import Path
import sys

from trace_delivery import INT, BRANCH, FP, LOAD, STORE, cluster, region

VECTOR = 5  # Already expanded compute or extract micro-op. Memory uses LOAD/STORE.
QUEUES = (INT, BRANCH, FP, LOAD, LOAD, VECTOR)
NAMES = ('int', 'branch', 'fp', 'mem', 'mem', 'vector')


def simulate(kinds, limits=(6, 3, 6), supply=8, *, fp=4, vector=4, delivery=None):
    """Limits are INT, branch, memory slot writes. Scalar stores cost two slots."""
    assert 1 <= supply <= 8 and limits[0] >= 1 and limits[1] >= 1 and limits[2] >= 2
    assert 1 <= fp <= 8 and 1 <= vector <= 8
    # LOAD accounts for both memory types. STORE only needs a separate drain count.
    caps = (24, 8, 12, 12, 0, 8)
    ports = (limits[0], limits[1], fp, limits[2], 0, vector)
    iq = [0] * len(caps)
    head = tail = 0
    counts = Counter()
    while head < len(kinds):
        counts['cycles'] += 1
        offered = min(len(kinds) - tail, supply, head + 16 - tail)
        new_tail = tail + (offered if delivery is None else delivery.step(offered))
        prior = iq.copy()
        free = [cap - n for cap, n in zip(caps, prior)]
        free[LOAD] -= 2 * prior[STORE]
        used = [0] * len(caps)
        for k in kinds[head:min(head+8, tail)]:
            bank = QUEUES[k]
            cost = 2 if k == STORE else 1
            if bank == LOAD and iq[k] - prior[k] >= 4:
                counts['lsq_port'] += 1
                break
            # MemIQ batch ready requires two committed free slots even for a lone load.
            if (bank == LOAD and free[LOAD] < 2) or used[bank]+cost > free[bank]:
                counts[NAMES[bank] + '_full'] += 1
                break
            if used[bank]+cost > ports[bank]:
                counts[NAMES[bank] + '_ports'] += 1
                break
            used[bank] += cost
            iq[k] += 1
            head += 1
        for i, width in enumerate((4, 2, 2, 3, 2, 1)):
            iq[i] -= min(prior[i], width)
        tail = new_tail
        assert 0 <= tail-head <= 16
    return counts


def bursts():
    """Synthetic, independent, post-expansion patterns at eight records/cycle."""
    other = [INT, LOAD, INT, BRANCH, FP, INT, LOAD]
    return {
        'fp4': ([FP]*4 + [INT]*4 + [LOAD]*4 + [INT]*4) * 1024,
        'vec4': ([VECTOR]*4 + other*4) * 512,
        'vec8': ([VECTOR]*8 + other*8) * 256,
        'dense_vec': [VECTOR] * 16384,
    }


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('Pass one or more Spike commit logs')
    streams = [[cluster(word) for _, word in region(Path(p))] for p in sys.argv[1:]]
    for fp, vec in ((2,1), (3,2), (4,4), (8,8)):
        def cycles(s):
            return simulate(s, (6,3,6), fp=fp, vector=vec)['cycles']
        print('FP/vector', fp, vec, 'regions', sum(map(cycles, streams)),
              {k: cycles(s) for k, s in bursts().items()}, flush=True)
    for supply in (8, 4):
        for limits in ((8,8,12),(6,3,6),(5,3,6),(4,2,6),(4,8,12),(8,2,12),(8,8,6),(6,4,8)):
            c = sum((simulate(s, limits, supply, fp=8, vector=8) for s in streams),Counter())
            print(supply, limits, round(sum(map(len,streams))/c['cycles'],4), dict(c),flush=True)
