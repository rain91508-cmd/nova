"""Directed checks for the hit-only Fetch scheduling model."""
import unittest

from bac_fetch_bandwidth import simulate
from bac_fetch_pairs import FT


def loop(target, count):
    return [FT(start=pc, n=2, taken="jump", target=target-pc)
            for pc in [0, target] * count], set(range(0, 2*count, 2))


class FetchBandwidthTest(unittest.TestCase):
    def test_first_pair_has_slack(self):
        fts, pairs = loop(96, 1)
        self.assertEqual(simulate(fts, pairs, "one")[0], 6)
        self.assertEqual(simulate(fts, pairs, "one", wide=False)[0], 7)

    def test_ftq_depth_absorbs_bursts_only(self):
        fts, pairs = loop(96, 256)
        for size in (16, 32, 64):
            cycles, stalled, peak = simulate(fts, pairs, "one", depth=size)
            self.assertEqual((cycles, peak), (516, size))
            self.assertGreater(stalled, 0)
        self.assertEqual(simulate(fts, pairs, "page"), (261, 0, 10))

    def test_port_constraints(self):
        # Synthetic same-bank pairs stress the consumer beyond the D2 filter.
        for target, expected in [(32, [261, 261, 261, 261]),
                                 (96, [516, 261, 261, 261]),
                                 (4128, [516, 516, 261, 261]),
                                 (64, [516, 516, 516, 261])]:
            fts, pairs = loop(target, 256)
            self.assertEqual([simulate(fts, pairs, mode)[0]
                              for mode in ("line", "page", "banks", "dual")], expected)

    def test_assembly_width_and_separate_groups(self):
        fts, pairs = loop(96, 1)
        fts[0].n, fts[1].n = 7, 3
        self.assertEqual(simulate(fts, pairs, "page")[0], 7)
        fts[0].n = 10
        self.assertEqual(simulate(fts, set(), "page", cross=True)[0], 7)
        self.assertEqual(simulate(fts, set(), "page")[0], 8)


if __name__ == "__main__":
    unittest.main()
