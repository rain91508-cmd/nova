"""Trace study for bac-fetch-correction.md. Input is Spike --log-commits, one hart."""
from dataclasses import dataclass
from pathlib import Path
import re
import sys


def region(path):
    """Include the first mcycle read, stop at the same PC next time. Keep one successor PC."""
    marker = None
    with path.open() as stream:
        for line in stream:
            match = re.match(r"core\s+0:\s+\d+ (0x\w+) \((0x\w+)\)", line)
            if not match:
                raise ValueError(f"Expected one hart's commit log, got {line!r}")
            pc, inst = (int(word, 16) for word in match.groups())
            if inst & 0xfffff07f == 0xb0002073:
                if marker == pc:
                    return pc
                if marker is None:
                    marker = pc
            if marker is not None:
                yield pc, inst
    raise ValueError("Missing mcycle markers")


def control(inst):
    if inst & 3 == 3:
        op = inst & 127
        if op == 0x63:
            return "cond"
        if op == 0x6f:
            return "call" if (inst >> 7) & 31 in (1, 5) else "jump"
        if op == 0x67:
            rd, rs1 = (inst >> 7) & 31, (inst >> 15) & 31
            if rs1 in (1, 5) and rd != rs1:
                return "return"  # Includes JALR with both pop and push hints.
            return "icall" if rd in (1, 5) else "indirect"
    else:
        form = (inst & 3, inst >> 13)
        if form in ((1, 6), (1, 7)):
            return "cond"
        if form == (1, 5):
            return "jump"
        if form == (2, 4) and inst & 0xf80 and not inst & 0x7c:
            if inst & 0x1000:
                return "icall"
            return "return" if (inst >> 7) & 31 in (1, 5) else "indirect"
    return None


@dataclass
class FT:
    start: int
    n: int = 0
    taken: str | None = None
    split: bool = False
    cond: int = 0
    first_cond: int | None = None
    banks: int = 0
    terminal: int | None = None
    target: int | None = None
    ghr: int = 0
    end: int | None = None


def targets(path):
    records = region(path)
    pc, inst = next(records)
    ghr = 0
    ft = FT(pc)
    while True:
        try:
            succ, following = next(records)
            end = False
        except StopIteration as stop:
            succ = stop.value
            end = True
        sequential = pc + (4 if inst & 3 == 3 else 2)
        kind = control(inst)
        if not kind and succ != sequential:
            raise ValueError(f"Unexpected discontinuity at {pc:#x}")
        # Key by last halfword. Neither fragment of a straddle may pair here.
        key = sequential - 2
        if key // 32 != pc // 32:
            ft.split = True
            yield ft
            ft = FT(key, split=True, ghr=ghr)
        ft.n += 1
        ft.end = sequential
        if kind == "cond":
            ghr = ((ghr << 1) | (succ != sequential)) & 0xfffff
            if not ft.cond:
                ft.first_cond = key
            ft.cond += 1
            bank = ((key >> 2) ^ ((key >> 1 & 1) * 16)) & 31
            ft.banks |= 1 << bank
        if kind and (kind != "cond" or succ != sequential):
            ft.taken = kind
            ft.terminal = key
            ft.target = succ
        if ft.taken or sequential % 32 == 0 or end:
            yield ft
            ft = FT(succ, ghr=ghr)
        if end:
            break
        pc, inst = succ, following


def pairs(fts, accept):
    """Maximum disjoint pairs for a fixed local predicate on a linear trace."""
    i = count = 0
    while i + 1 < len(fts):
        a, b = fts[i:i+2]
        if a.taken and b.taken and accept(a, b):
            count += 1
            i += 2
        else:
            i += 1
    return count


def plain(a, b, allow_call=False):
    direct = ("cond", "jump", "call") if allow_call else ("cond", "jump")
    return (a.taken in direct and b.taken in direct and not a.split and not b.split
            and not (a.taken == b.taken == "call"))


def feasible(a, b, allow_call=False):
    # Same 32-byte window or different banks, using address bit 5.
    shared = a.start // 32 == b.start // 32
    return (plain(a, b, allow_call) and (shared or (a.start ^ b.start) & 32)
            and not (a.banks & b.banks) and a.n + b.n <= 8)


def sparse(a, b, allow_call=False):
    return feasible(a, b, allow_call) and max(a.cond, b.cond) <= 1


def candidate(a, b, allow_call=False):
    return sparse(a, b, allow_call) and bool((a.start ^ b.start) & 32)


def return_wait(fts, forward):
    """Ideal greedy pairing, one group/cycle. S5 effects visible at S1+5."""
    i = cycle = stalls = blocked = 0
    visible, latest = 0, None
    while i < len(fts):
        paired = i + 1 < len(fts) and candidate(fts[i], fts[i+1], allow_call=True)
        for lane in fts[i:i + 1 + paired]:
            if lane.taken == "return" and cycle < visible and not (forward and latest == "call"):
                blocked += 1
                stalls += visible - cycle
                cycle = visible
            if lane.taken in ("call", "icall", "return"):
                latest, visible = lane.taken, cycle + 5
        cycle += 1
        i += 1 + paired
    return blocked, stalls


def hint_study(fts, history_bits, entries=64, delay=8, threshold=2, allow_call=False,
               lookup="all"):
    # "current" and "ahead" train on group leaders only.
    """Cold, tagged last-pair table. Delay is in correct-path FTs, not cycles."""
    assert lookup in ("all", "current", "ahead") and delay >= 2
    table = [None] * entries

    def tag(a):
        return a.start, a.ghr & ((1 << history_bits) - 1)

    def index(a):
        return ((a.start >> 1) ^ (a.start >> 7) ^ tag(a)[1]) % entries

    def signature(a, b):
        if not candidate(a, b, allow_call):
            return None
        return (tag(a), a.terminal, a.target, a.taken, a.banks,
                b.terminal, b.target, b.taken, b.banks)

    skip = False
    hits = attempts = 0
    training = {}
    saved_index = saved_hint = None
    for i in range(len(fts) - 1):
        slot = training.pop(i - delay, None)
        if slot is not None:
            a, b = fts[i-delay:i-delay+2]
            old = table[slot]
            sig = signature(a, b)
            if sig:
                confidence = min(old[1] + 1, 3) if old and old[0] == sig else 1
                table[slot] = (sig, confidence)
            elif old and old[0][0] == tag(a):
                table[slot] = (old[0], max(old[1] - 1, 0))
        if skip:
            if lookup == "all":
                training[i] = index(fts[i])
            skip = False
            continue
        a, b = fts[i:i+2]
        slot = index(a)
        if lookup == "ahead":
            # Use the snapshot read at the previous group's issue.
            hint = saved_hint
            if saved_index is not None:
                training[i] = saved_index
            saved_index, saved_hint = slot, table[slot]
        else:
            hint = table[slot]
            training[i] = slot
        if hint and hint[1] >= threshold and hint[0][0] == tag(a):
            attempts += 1
            if hint[0] == signature(a, b):
                hits += 1
                skip = True
    return hits, attempts - hits


def paired_btb(fts, history_bits, slots=1, sets=16, ways=4, delay=8, contextual=False, diagnostics=None, direction=False):
    """Predecessor-window descriptors. Ordered dictionaries give LRU order."""
    assert slots > 0 and ways > 0 and sets > 0 and delay >= 2
    assert not (contextual and direction)
    assert not (contextual or direction) or history_bits == 0
    counters = [2] * 1024

    def direction_index(key, ghr):
        return ((key >> 1) ^ (key >> 11) ^ ghr) & 1023
    confidence = [0] * 1024
    banks = [{} for _ in range(sets)]
    training = {}
    previous = None
    snapshot = {}
    hits = wrong_a = wrong_b = 0
    skip = False

    def signature(ft):
        return ft.terminal, ft.target, ft.taken, ft.banks

    for i in range(len(fts) - 1):
        if i >= delay:
            # Model a branch install on first observation, including a paired B.
            resolved = fts[i-delay]
            if direction and resolved.first_cond is not None:
                d = direction_index(resolved.first_cond, resolved.ghr)
                delta = 1 if resolved.first_cond == resolved.terminal else -1
                counters[d] = min(3, max(0, counters[d] + delta))
            window = resolved.start // 32
            bank = banks[window % sets]
            if (resolved.taken or resolved.cond) and window not in bank:
                if len(bank) == ways:
                    del bank[next(iter(bank))]
                bank[window] = {}
        event = training.pop(i - delay, None)
        if event is not None:
            owner, row, key, pair, index = event
            # An evicted and reinstalled owner has a different row identity.
            if banks[owner % sets].get(owner) is row:
                old = row.get(key)
                if contextual:
                    delta = 1 if pair else -1
                    confidence[index] = min(3, max(0, confidence[index] + delta))
                if pair:
                    count = min(3, old[1] + 1) if old and old[0] == pair else 1
                    row.pop(key, None)
                    if len(row) == slots:
                        del row[next(iter(row))]
                    row[key] = pair, count
                elif old:
                    row[key] = old[0], max(0, old[1] - 1)
        if skip:
            skip = False
            continue
        a, b = fts[i:i+2]
        key = a.start, a.ghr & ((1 << history_bits) - 1)
        pair = (signature(a), signature(b)) if candidate(a, b, allow_call=True) else None
        index = ((a.start >> 1) ^ (a.start >> 11) ^ (a.ghr & 63)) & 1023
        if previous is not None:
            owner, row = previous
            if banks[owner % sets].get(owner) is row:
                training[i] = (*previous, key, pair, index)
            else:
                snapshot = {}  # Invalidate even a registered hint on eviction.
        hint = snapshot.get(key)
        enabled = False
        if hint and direction:
            pred_a, pred_b = hint[0]
            post_a = a.ghr
            if pred_a[3]:
                post_a = (post_a << 1) | int(pred_a[2] == "cond")
            enabled = pred_b[2] != "cond" or counters[direction_index(pred_b[0], post_a)] >= 2
        elif hint:
            enabled = (confidence[index] if contextual else hint[1]) >= 2
        if hint and enabled:
            if hint[0] == pair:
                hits += 1
                skip = True
            elif hint[0][0] != signature(a):
                wrong_a += 1
            else:
                wrong_b += 1
                if diagnostics is not None:
                    predicted_key, _, predicted_type, _ = hint[0][1]
                    if (predicted_type == "cond" and b.first_cond == predicted_key
                            and b.terminal != predicted_key):
                        diagnostics["b_fallthrough"] += 1
                        if b.cond > 1:
                            diagnostics["b_more_cond"] += 1
        # Only the group leader reads L1. Save immutable values for the next issue.
        window = a.start // 32
        bank = banks[window % sets]
        row = bank.pop(window, None)
        if row is None:
            previous, snapshot = None, {}
        else:
            bank[window] = row
            previous, snapshot = (window, row), row.copy()
    return hits, wrong_a, wrong_b


def report(path):
    fts = list(targets(path))
    n = len(fts)
    diag = {"b_fallthrough": 0, "b_more_cond": 0}
    contextual = paired_btb(fts, 0, contextual=True, diagnostics=diag)
    print(path.stem, sum(ft.n for ft in fts), n, sum(bool(ft.taken) for ft in fts),
          pairs(fts, lambda a, b: True), pairs(fts, plain),
          pairs(fts, lambda a, b: plain(a, b) and a.start // 32 == b.start // 32),
          pairs(fts, lambda a, b: plain(a, b) and a.start // 64 == b.start // 64),
          pairs(fts, lambda a, b: plain(a, b) and (a.start ^ b.start) & 32),
          pairs(fts, lambda a, b: plain(a, b) and a.n + b.n <= 8),
          pairs(fts, feasible),
          pairs(fts, sparse), pairs(fts, candidate),
          pairs(fts, lambda a, b: candidate(a, b, allow_call=True)),
          *hint_study(fts, 0), *hint_study(fts, 6), *hint_study(fts, 6, threshold=3),
          *hint_study(fts, 6, allow_call=True), sum(ft.taken == "return" for ft in fts),
          *return_wait(fts, False), *return_wait(fts, True),
          *hint_study(fts, 6, allow_call=True, lookup="current"),
          *hint_study(fts, 6, allow_call=True, lookup="ahead"),
          *paired_btb(fts, 0), *paired_btb(fts, 6), *paired_btb(fts, 6, slots=2),
          *contextual, diag["b_fallthrough"], diag["b_more_cond"],
          *paired_btb(fts, 0, direction=True))


if __name__ == "__main__":
    print("region insns FTs taken TT direct same32 same64 diffBank fit8 joint joint1 opposite withCall hit0 wrong0 hit6 wrong6 strong6 miss6"
          " callHit6 callWrong6 returns blocked wait bypassBlocked bypassWait currentHit currentWrong aheadHit aheadWrong"
          " pcHit pcBadA pcBadB ghrHit ghrBadA ghrBadB twoHit twoBadA twoBadB ctxHit ctxBadA ctxBadB ctxBFallthrough ctxBMoreCond dirHit dirBadA dirBadB")
    for filename in sys.argv[1:]:
        report(Path(filename))
