"""TC-24 through TC-26 scalar checkpoint diagnostics, ideal supply and correct path."""
from collections import Counter, deque
from pathlib import Path
import sys

from trace_delivery import Dispatch, bundle, cluster, control, region


def grouped(flags, start, end, interval, *, slot_available=True, forced=False):
    """Scalar prefix under TC-26 B. Caller handles serialization and save readiness."""
    stop = min(start + 8, end)
    first = None
    for i in range(start, stop):
        mandatory = first is None and (forced or interval >= 16)
        if mandatory and not slot_available:
            return i, interval, None
        if first is None and slot_available and (flags[i] or mandatory):
            interval = 0
            first = i
        else:
            interval += 1
    return stop, interval, first


def checkpoint_pressure(flags, width, capacity=192):
    """TC-26 demand after each fixed-width acceptance, with a sliding ROB window."""
    assert 1 <= width <= 8
    live = deque()
    histogram = Counter()
    interval = 0
    for start in range(0, len(flags), width):
        pos, interval, first = grouped(flags, start, min(start + width, len(flags)), interval)
        if first is not None:
            live.append(first)
        while live and live[0] < pos - capacity:
            live.popleft()
        histogram[len(live)] += 1
    return histogram


def replay(words, policy):
    kinds = [control(w) for w in words]
    flags = [k is not None for k in kinds]
    # Optimistic bound for verified direct targets. Logs contain no verification bit.
    if policy in ('skip_direct', 'grouped_skip_direct'):
        flags = [k not in (None, 'jump', 'call') for k in kinds]
    dispatch = Dispatch([cluster(w) for w in words])
    pos = interval = 0
    busy = False
    counts = Counter(instructions=len(words))
    while dispatch.pos < len(words):
        counts['cycles'] += 1
        if dispatch.credit(pos) and pos < len(words):
            end = min(pos + 8, len(words))
            if policy in ('grouped', 'grouped_skip_direct'):
                pos, interval, first = grouped(flags, pos, end, interval)
                if first is not None:
                    counts['saves'] += 1
                    if kinds[first] not in (None, 'jump', 'call'):
                        counts['exact_cond_or_indirect'] += 1
                    for j in range(first + 1, pos):
                        if flags[j]:
                            counts['shared'] += 1
                            counts['distance'] += j - first
            else:
                mode = 'prefix1' if policy == 'skip_direct' else policy
                pos, interval, busy = bundle(flags, pos, end, interval, busy, mode)
        dispatch.step(pos)
    return counts


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('Pass one or more Spike commit logs')
    streams = [[word for _, word in region(Path(p))] for p in sys.argv[1:]]
    for policy in ('c5', 'pipelined', 'prefix1', 'skip_direct', 'prefix2', 'grouped',
                   'grouped_skip_direct'):
        c = sum((replay(words, policy) for words in streams), Counter())
        print(policy, dict(c), round(c['instructions'] / c['cycles'], 4))
    eligible = [[control(w) not in (None, 'call', 'jump') for w in words] for words in streams]
    for rob_size, usable in ((32, 7), (192, 46)):
        for width in (8, 4, 2):
            h = sum((checkpoint_pressure(flags, width, rob_size) for flags in eligible), Counter())
            print('ROB', rob_size, 'accepted width', width, 'peak', max(h, default=0),
                  'over', usable, sum(n for k, n in h.items() if k > usable), 'of', sum(h.values()))
