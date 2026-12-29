"""Trace-only comparison of paired BTB history policies. See bac-fetch-correction.md."""
from dataclasses import dataclass
from pathlib import Path
import sys

from bac_fetch_pairs import candidate, paired_btb, targets


@dataclass(frozen=True)
class Lane:
    terminal: int | None
    target: int | None
    kind: str | None
    cond: int | None


def lane(ft):
    return Lane(ft.terminal, ft.target, ft.taken, ft.first_cond)


@dataclass(frozen=True)
class Descriptor:
    a: Lane
    b: Lane
    tail: bool = False  # Learned a full sequential B suffix for this conditional.


def observe(a, b, allow_tail):
    """Resolved evidence only. Never use this result to enable the current prediction."""
    if candidate(a, b, allow_call=True):
        return Descriptor(lane(a), lane(b))
    if (allow_tail and a.taken in ("cond", "jump", "call") and a.cond <= 1
            and not a.split and not b.split and (a.start ^ b.start) & 32
            and a.n + b.n <= 8 and b.cond == 1 and b.taken is None
            and b.end == (b.start & ~31) + 32):
        return Descriptor(lane(a), lane(b), True)
    return None


def merge(old, new):
    # Only unite complementary observations of the same direct conditional.
    if (old is not None and old.a == new.a and old.b.cond == new.b.cond
            and (old.b.target is None or new.b.target is None or old.b.target == new.b.target)
            and old.b.kind in ("cond", None) and new.b.kind in ("cond", None)):
        primary = new.b if new.b.kind == "cond" else old.b
        return Descriptor(new.a, primary, old.tail or new.tail)
    return new


def a_index(key, history):
    # Nova gshare_v2::pure::counter_index, 4096 cells, 16 banks, shift 2.
    group, odd = key >> 2, (key >> 1) & 1
    bank = (group ^ (odd << 3)) & 15
    return (((group ^ (odd * 0x01000193) ^ history) & 255) << 4) | bank


def b_index(key, history, entries):
    return ((key >> 1) ^ (key >> 11) ^ history) & (entries - 1)


def train(table, index, outcome):
    table[index] = max(0, min(3, table[index] + (1 if outcome else -1)))


def predict(desc, history, a_table, b_table, strong):
    """Only registered metadata, current history and modeled S1 reads are inputs."""
    a, b = desc.a, desc.b
    if a.cond is not None:
        expected = a.kind == "cond"
        if a_table is not None and (a_table[a_index(a.cond, history)] >= 2) != expected:
            return None
        history = (history << 1) | int(expected)
    if b_table is None or b.cond is None:
        return b
    c = b_table[b_index(b.cond, history, len(b_table))]
    if strong and c in (1, 2):
        return None
    if c >= 2:
        return b if b.kind == "cond" else None
    if desc.tail:
        return Lane(None, None, None, b.cond)
    # Includes a known non-taken conditional before an unconditional jump or call.
    return b if b.kind in ("jump", "call") else None


@dataclass
class Stats:
    tt: int = 0
    fall: int = 0
    bad_a: int = 0
    bad_b: int = 0
    held: int = 0
    b_needs_more_keys: int = 0
    issued_b_cond: int = 0

    def score(self, cost):
        return self.tt + self.fall - cost * (self.bad_a + self.bad_b)


def study(fts, *, check_a=True, check_b=True, strong=False, allow_tail=False,
          entries=1024, gates=1024, delay=8, threshold=2, reliability=False, pair_starts=None):
    """Keep C's LRU, feedback timing, grouping, eligibility and cold start."""
    assert delay >= 2 and entries > 0 and entries & (entries - 1) == 0
    assert gates > 0 and gates & (gates - 1) == 0
    assert check_b or not (allow_tail or strong)
    sets = [{} for _ in range(16)]
    a_table = [0] * 4096 if check_a else None
    b_table = [2] * entries if check_b else None
    gate = [0] * gates
    pending = {}
    previous = None
    skip = False
    result = Stats()
    for i in range(len(fts) - 1):
        if i >= delay:
            resolved = fts[i-delay]
            key = resolved.first_cond
            if key is not None:
                taken = key == resolved.terminal
                if check_a:
                    train(a_table, a_index(key, resolved.ghr), taken)
                if check_b:
                    train(b_table, b_index(key, resolved.ghr, entries), taken)
            window = resolved.start // 32
            ways = sets[window % 16]
            if (resolved.taken or resolved.cond) and window not in ways:
                if len(ways) == 4:
                    del ways[next(iter(ways))]
                ways[window] = {}
        feedback = pending.pop(i-delay, None)
        if feedback is not None:
            owner, row, pc, index, truth, reward = feedback
            if sets[owner % 16].get(owner) is row:
                train(gate, index, reward)
                if truth is not None:
                    new = merge(row.get(pc), truth)
                    row.clear()
                    row[pc] = new
        if skip:
            skip = False
            continue
        a, b = fts[i:i+2]
        if previous is not None:
            owner, row, snapshot = previous
            if sets[owner % 16].get(owner) is row:
                index = ((a.start >> 1) ^ (a.start >> 11) ^ (a.ghr & 63)) & (gates - 1)
                desc = snapshot.get(a.start)
                enabled = desc is not None and gate[index] >= threshold
                # Compute a shadow answer even on suppression. It can train the gate later.
                guess = predict(desc, a.ghr, a_table, b_table, strong) if desc else None
                prediction = guess if enabled else None
                truth = observe(a, b, allow_tail)
                reward = truth is not None
                if reliability and desc is not None and truth is not None:
                    reward = desc.a == truth.a and guess == truth.b
                pending[i] = owner, row, a.start, index, truth, reward
                if enabled and prediction is None:
                    result.held += 1
                elif prediction is not None:
                    result.issued_b_cond += int(prediction.cond is not None)
                    if desc.a != lane(a):
                        result.bad_a += 1
                    elif truth is None or prediction != truth.b:
                        result.bad_b += 1
                        # Measure only the executed suffix. L2 can see additional
                        # unexecuted candidates, absent from this commit trace.
                        if b.cond > 1 or (b.cond and b.first_cond != prediction.cond):
                            result.b_needs_more_keys += 1
                    else:
                        if prediction.kind is None:
                            result.fall += 1
                        else:
                            result.tt += 1
                        if pair_starts is not None:
                            pair_starts.add(i)
                        skip = True
        window = a.start // 32
        ways = sets[window % 16]
        row = ways.pop(window, None)
        previous = None
        if row is not None:
            ways[window] = row
            previous = window, row, row.copy()
    return result


MODES = {
    "C-raw": dict(check_a=False, check_b=False),
    "C": dict(check_b=False),
    "D-TT": dict(),
    "D-tail": dict(allow_tail=True),
    "D-strong": dict(allow_tail=True, strong=True),
    "C-3": dict(check_b=False, threshold=3),
    "C-feedback": dict(check_b=False, reliability=True, threshold=3),
    "D-TT-feedback": dict(reliability=True, threshold=3),
    "D-tail-feedback": dict(allow_tail=True, reliability=True, threshold=3),
    "D-strict": dict(allow_tail=True, strong=True, reliability=True, threshold=3),
    "D-small": dict(allow_tail=True, strong=True, reliability=True, threshold=3,
                    gates=512, entries=512),
}


def report(path, delays):
    fts = list(targets(path))
    for delay in delays:
        for label, config in MODES.items():
            s = study(fts, delay=delay, **config)
            if label == "C-raw":
                assert (s.tt, s.bad_a, s.bad_b) == paired_btb(fts, 0, contextual=True, delay=delay)
            print(path.stem, label, delay, s.tt, s.fall, s.bad_a, s.bad_b, s.held,
                  *(s.score(cost) for cost in (1, 2, 3)), s.issued_b_cond, s.b_needs_more_keys)


if __name__ == "__main__":
    delays = [8]
    args = sys.argv[1:]
    if args[:1] == ["--sweep"]:
        delays = [4, 8, 16, 32]
        args = args[1:]
    print("workload policy delay TT fall badA badB held net1 net2 net3 issuedBCond extraBKeys")
    for filename in args:
        report(Path(filename), delays)
