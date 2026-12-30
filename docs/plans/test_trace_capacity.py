"""Placement and replacement invariants for the TC-30 diagnostic."""
import unittest

from trace_capacity import placement, replay


class TraceCapacityTest(unittest.TestCase):
    def test_bank_and_row(self):
        for pc in range(0, 4096, 2):
            index = placement(pc, 8)
            self.assertIn(index, range(32))
            self.assertEqual(index % 4, (pc >> 5) & 3)

    def test_variant_limit_uses_same_start_lru(self):
        a, b, c, other = (0, 1, 8), (0, 2, 8), (0, 3, 8), (1024, 4, 8)
        s = replay([other, a, b, a, c, other, a, b], 128)
        self.assertEqual((s['hits'], s['variant_evictions'], s['set_evictions']), (3, 2, 0))

    def test_set_pressure_and_no_reserved_way(self):
        a, b, c, d, e = [(1024*i, i, 1) for i in range(5)]
        s = replay([a, b, c, d, a, e, b], 128)
        self.assertEqual((s['hits'], s['variant_evictions'], s['set_evictions']), (1, 0, 2))

    def test_invalid_configuration(self):
        for args in [(64, 2, 4), (120, 4, 2), (96, 4, 2)]:
            with self.assertRaises(AssertionError):
                replay([], *args)
