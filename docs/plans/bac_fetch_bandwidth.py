"""Hit-only Fetch bandwidth experiment for the D2 correct-path group stream."""
from pathlib import Path
import sys

from bac_fetch_direction import MODES, study
from bac_fetch_pairs import targets


def compatible(a, b, mode):
    if mode == "one":
        return False
    if mode == "line":
        return a.start // 64 == b.start // 64
    if mode in ("page", "banks"):
        return (bool((a.start ^ b.start) & 32)
                and (mode == "banks" or a.start // 4096 == b.start // 4096))
    assert mode == "dual"
    return True


def simulate(fts, pairs, mode, *, wide=True, cross=False, depth=16, pdb=8):
    """Cycle of last walk, FTQ credit stalls, and peak FTQ occupancy.

    Each pointer denotes the first FT not yet processed by that stage.
    The walk precedes fill. Pop frees credits for the following cycle.
    No wrong paths, RAS waits, cache misses, faults or downstream stalls.
    """
    assert depth >= 2 and pdb >= 1
    n = len(fts)
    confirm = [0] * n
    ready = [0] * n
    walk = fill = req = produced = cycle = stalls = peak = 0
    left = [ft.n for ft in fts]
    while walk < n:
        assert cycle < 12 * n + 10
        old_fill = fill
        if walk < fill:
            a = fts[walk]
            used = min(left[walk], 8)
            left[walk] -= used
            if not left[walk]:
                first = walk
                walk += 1
                if (wide and walk < fill and used < 8 and (cross or first in pairs)
                        and a.taken and a.target == fts[walk].start
                        and not a.split and not fts[walk].split):
                    left[walk] -= min(left[walk], 8 - used)
                    if not left[walk]:
                        walk += 1
        for _ in range(2 if wide else 1):
            if (fill == req or fill - walk == 2 or confirm[fill] > cycle
                    or ready[fill] > cycle):
                break
            fill += 1
        if req < produced and req - old_fill < pdb:
            count = 1
            if (req + 1 < produced and req + 1 - old_fill < pdb
                    and compatible(fts[req], fts[req+1], mode)):
                count = 2
            for j in range(req, req + count):
                ready[j] = cycle + 2
            req += count
        if produced < n:
            count = 2 if produced in pairs else 1
            if produced - old_fill + count <= depth:
                for j in range(produced, produced + count):
                    confirm[j] = cycle + 4
                produced += count
            else:
                stalls += 1
        peak = max(peak, produced - old_fill)
        assert walk <= fill <= req <= produced <= n
        assert req - fill <= pdb and fill - walk <= 2 and peak <= depth
        cycle += 1
    return cycle, stalls, peak


def report(path):
    fts = list(targets(path))
    pairs = set()
    s = study(fts, pair_starts=pairs, **MODES["D-strict"])
    assert s.tt + s.fall == len(pairs)
    same_line = same_page = runs = 0
    for i in pairs:
        a, b = fts[i:i+2]
        assert a.target == b.start and compatible(a, b, "banks") and a.n + b.n <= 8
        same_line += compatible(a, b, "line")
        same_page += a.start // 4096 == b.start // 4096
        runs += i + 2 in pairs
    baseline = simulate(fts, pairs, "one", wide=False)
    single = simulate(fts, pairs, "one")
    line = simulate(fts, pairs, "line")
    page = simulate(fts, pairs, "page")
    banks = simulate(fts, pairs, "banks")
    dual = simulate(fts, pairs, "dual")
    adjacent = [simulate(fts, pairs, mode, cross=True)[0]
                for mode in ("one", "line", "page", "banks", "dual")]
    print(path.stem, len(fts), len(pairs), same_line, same_page, runs,
          baseline[0], single[0], line[0], page[0], banks[0], dual[0], single[1], banks[1],
          *adjacent)


if __name__ == "__main__":
    print("trace FTs pairs sameLine samePage consecutive scalar one line page banks dual "
          "oneStall banksStall anyOne anyLine anyPage anyBanks anyDual")
    for filename in sys.argv[1:]:
        report(Path(filename))
