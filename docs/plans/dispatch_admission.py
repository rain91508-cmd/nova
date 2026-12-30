"""TC-27. Isolate Dispatch FIFO admission and visibility with ideal scalar supply."""
from collections import Counter
from pathlib import Path
import sys

from trace_delivery import Dispatch, cluster, region


def simulate(kinds, width, partial, registered, depth=16):
    """No same-cycle credit from pops. Stop at final IQ insertion."""
    d = Dispatch(kinds, partial=partial, capacity=depth)
    tail = 0
    stats = Counter(insns=len(kinds))
    while d.pos < len(kinds):
        old_tail = tail
        n = min(width, d.credit(tail), len(kinds) - tail)
        if not n and tail < len(kinds):
            stats['blocked'] += 1
        tail += n
        d.step(old_tail if registered else tail)
        stats['cycles'] += 1
        assert 0 <= tail - d.pos <= depth
    return stats


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('Pass one or more Spike commit logs')
    streams = [[cluster(word) for _, word in region(Path(p))] for p in sys.argv[1:]]
    for width in (4, 8):
        for partial, registered, depth in (
            (False, False, 16), (True, False, 16), (False, True, 16),
            (True, True, 16), (True, True, 24), (True, True, 32)
        ):
            c = sum((simulate(s, width, partial, registered, depth) for s in streams), Counter())
            print(width, 'prefix' if partial else 'full', 'reg' if registered else 'bypass',
                  depth, c['cycles'], c['blocked'], round(c['insns']/c['cycles'], 5))
