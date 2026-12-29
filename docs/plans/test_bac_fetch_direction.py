"""Directed trace-model checks. Run with Python from Nova's root."""
from dataclasses import replace
import unittest

from bac_fetch_direction import MODES, a_index, b_index, merge, observe, predict, study
from bac_fetch_pairs import FT


class PairDirectionTest(unittest.TestCase):
    def setUp(self):
        self.a = FT(0x1000, 1, "cond", cond=1, first_cond=0x1002, banks=1 << 16,
                    terminal=0x1002, target=0x1038, end=0x1004)
        self.b = FT(0x1038, 1, "cond", cond=1, first_cond=0x103a, banks=1 << 30,
                    terminal=0x103a, target=0x1000, end=0x103c)
        self.nt = replace(self.b, n=2, taken=None, terminal=None, target=None, end=0x1040)
        self.tt = observe(self.a, self.b, True)
        self.tail = observe(self.a, self.nt, True)
        self.left = [0] * 4096
        self.left[a_index(0x1002, 0)] = 3
        self.right = [0] * 1024

    def test_tail_needs_complete_evidence(self):
        self.assertIsNone(observe(self.a, self.nt, False))
        for change in (dict(end=0x103c), dict(cond=2), dict(split=True), dict(n=8)):
            self.assertIsNone(observe(self.a, replace(self.nt, **change), True))
        self.assertIsNone(predict(self.tt, 0, self.left, self.right, True))
        both = merge(self.tt, self.tail)
        self.assertEqual(both, merge(self.tail, self.tt))
        self.assertEqual(predict(both, 0, self.left, self.right, True), self.tail.b)

    def test_post_a_history_and_weak_counter(self):
        both = merge(self.tt, self.tail)
        idx = b_index(0x103a, 1, 1024)
        self.right[idx] = 2
        self.assertIsNone(predict(both, 0, self.left, self.right, True))
        self.right[idx] = 3
        self.assertEqual(predict(both, 0, self.left, self.right, True), self.tt.b)
        self.assertIsNone(predict(self.tail, 0, self.left, self.right, True))
        self.left[a_index(0x1002, 0)] = 0
        self.assertIsNone(predict(both, 0, self.left, self.right, True))

    def test_no_inherited_tail_after_replacement(self):
        both = merge(self.tt, self.tail)
        for new in (replace(self.tt, a=replace(self.tt.a, target=0x1238)),
                    replace(self.tt, b=replace(self.tt.b, target=0x2000)),
                    replace(self.tt, b=replace(self.tt.b, cond=0x103e, terminal=0x103e))):
            self.assertEqual(merge(both, new), new)

    def test_repeated_pairs_warm_up_and_gate_recovers(self):
        a = replace(self.a, taken="jump", cond=0, banks=0, first_cond=None)
        b = replace(self.b, taken="jump", cond=0, banks=0, first_cond=None)
        cfg = MODES["D-strict"]
        self.assertEqual(study([a, b] * 4, **cfg).tt, 0)
        result = study([a, b] * 128, **cfg)
        self.assertGreater(result.tt, 0)
        self.assertEqual(result.bad_a + result.bad_b + result.fall, 0)
        self.assertIsNone(observe(replace(a, taken="call"), replace(b, taken="call"), True))


if __name__ == "__main__":
    unittest.main()
