"""TCT lookup sensitivity for BAC A and B. Only correct-path D-strict pairs."""
from collections import Counter
from pathlib import Path
import sys

from bac_fetch_direction import MODES, study
from bac_fetch_pairs import targets
from tct_reentry import events, simulate


def index(pc, banked):
    key = ((pc >> 1) ^ (pc >> 10)) & 511
    if banked:
        # Replace hash bit 4 with the unfurled window selector PC[5].
        key = (key & ~16) | ((pc >> 1) & 16)
    return key


def compare(path):
    fts = list(targets(path))
    a = set()
    study(fts, pair_starts=a, **MODES['D-strict'])
    b = {i+1 for i in a}
    positions = []
    stream = events(path, ft_positions=positions)
    c = Counter(pairs=len(a))
    for i in a:
        u, v = fts[i].start, fts[i+1].start
        assert (index(u, True) ^ index(v, True)) & 16
        if not (index(u, False) ^ index(v, False)) & 16:
            c['fold_conflicts'] += 1
    # Only count a B that could start a new run. No replay of a suppressed A
    # inside its skipped candidate. FTQ regrouping does not relabel BAC lanes.
    active = False
    for (_, lanes, hit, eligible), pos in zip(stream, positions):
        if pos in b and eligible:
            c['b_starts'] += 1
            if hit and not active:
                c['b_entry'] += 1
                if lanes < 8:
                    c['b_short_candidate'] += 1
        active = hit and (active or eligible)
    for label, hints in (('leader', [i not in b for i in positions]), ('both', None)):
        # No hint means ordinary trace eligibility. All switches still supply feedback.
        results = simulate(stream, 'override', index_fn=lambda pc: index(pc, True), hints=hints)
        for key in ('entries', 'instructions', 'short'):
            c[label+'_'+key] = results[key]
    return c


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('Pass one or more Spike commit logs')
    print(sum((compare(Path(p)) for p in sys.argv[1:]), Counter()))
