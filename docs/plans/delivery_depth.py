"""TC-32. Registered packed delivery FIFO feeding TC-27 C and TC-28/29 insertion."""
from collections import deque
from pathlib import Path
import sys

from dispatch_ports import simulate
from trace_delivery import cluster, region


class Delivery:
    """One append per cycle, no same-cycle consumption of new data or freed space."""
    def __init__(self, depth, credit_delay, supply=8):
        assert depth >= 8 and credit_delay >= 1 and 1 <= supply <= 8
        self.depth = self.free = depth
        self.pending = deque([0] * credit_delay)
        self.ready = 0
        self.supply = supply

    def step(self, demand):
        self.free += self.pending.popleft()
        accepted = min(self.ready, demand)
        appended = min(self.supply, self.free)
        self.pending.append(accepted)
        self.free -= appended
        self.ready += appended - accepted
        assert self.ready + self.free + sum(self.pending) == self.depth
        return accepted


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('Pass one or more Spike commit logs')
    streams = [[cluster(word) for _, word in region(Path(p))] for p in sys.argv[1:]]
    for delay in (1, 2, 3):
        for depth in (16, 24, 32):
            cycles = sum(simulate(s, delivery=Delivery(depth, delay))['cycles'] for s in streams)
            print(delay, depth, cycles, round(sum(map(len, streams))/cycles, 4), flush=True)
