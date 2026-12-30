"""TC-33/34. Fixed greedy trace observations and delivery-time TCT training."""
from collections import Counter
from pathlib import Path
import sys

from trace_capacity import replay
from trace_start_study import candidates, trace_end


def events(path, *, ft_positions=None):
    insts, first, last, split, greedy, starts = candidates(path)
    ids, stream, eligible, hits = {}, [], [], []
    for i in sorted(greedy):
        end = trace_end(first, last, split, i)
        seq = tuple(insts[i:end])
        stream.append((seq[0][0], ids.setdefault(seq, len(ids)), len(seq)))
        eligible.append(i in starts)
        if ft_positions is not None:
            ft_positions.append(first[i])
    replay(stream, 128, observations=hits)
    return [(pc, n, hit, start) for (pc, _, n), hit, start in zip(stream, hits, eligible)]


class DeliveryRun:
    """One thread. Emit at most one (index, delta) per run, before feedback queuing."""
    def __init__(self, threshold=8):
        assert threshold > 0
        self.threshold = threshold
        self.owner = None
        self.count = 0

    def step(self, *, start=None, completed=0, decode=False, cancel=False):
        """start marks the first accepted trace append. Count only last micro-ops."""
        if cancel:
            self.owner = None
            self.count = 0
            return None
        if decode:
            assert start is None and completed == 0
            key = self.owner
            short = self.count < self.threshold
            self.owner = None
            self.count = 0
            return (key, -1) if key is not None and short else None
        if start is not None:
            assert self.owner is None
            self.owner = start
        assert completed >= 0 and (self.owner is not None or completed == 0)
        if self.count < self.threshold:
            self.count = min(self.threshold, self.count + completed)
            if self.count == self.threshold:
                return self.owner, 1
        return None


def simulate(events, policy, period=16, threshold=8, *, index_fn=None, hints=None):
    """All eligible starts hinted. Sample suppressed short entries by period per index."""
    assert policy in ('always', 'sample', 'override') and period >= 1
    counters, skips = [2]*512, [0]*512
    run = DeliveryRun(threshold)
    s = Counter()
    for i, (pc, lanes, hit, eligible) in enumerate(events):
        if not hit:
            feedback = run.step(decode=True)
            if feedback is not None:
                owner, delta = feedback
                counters[owner] = max(0, counters[owner]+delta)
                s['short'] += 1
            continue
        start = None
        if run.owner is None:
            if not eligible:
                continue
            idx = ((pc >> 1) ^ (pc >> 10)) & 511 if index_fn is None else index_fn(pc)
            hinted = hints is None or hints[i]
            if policy != 'always' and hinted and counters[idx] < 2:
                if policy == 'override' and lanes >= threshold:
                    s['overrides'] += 1
                else:
                    skips[idx] += 1
                    if skips[idx] < period:
                        s['skips'] += 1
                        continue
                    skips[idx] = 0
                    s['samples'] += 1
            start = idx
            s['entries'] += 1
        s['instructions'] += lanes
        feedback = run.step(start=start, completed=lanes)
        if feedback is not None:
            owner, delta = feedback
            counters[owner] = min(3, counters[owner]+delta)
            skips[owner] = 0
            s['long'] += 1
    return s


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('Pass one or more Spike commit logs')
    streams = [events(Path(p)) for p in sys.argv[1:]]
    for policy in ('always', 'sample', 'override'):
        print(policy, sum((simulate(stream, policy) for stream in streams), Counter()))
