"""Directed checks for the trace opportunity model. No DUT required."""

import unittest
from dataclasses import replace

from bac_fetch_pairs import FT
from trace_delivery import (
    BRANCH,
    INT,
    LOAD,
    STORE,
    Dispatch,
    bundle,
    key,
    lookup,
    rename,
    scalar,
    service,
)


class TraceDeliveryTest(unittest.TestCase):
    a = FT(start=8, n=3, end=20, taken="jump", target=0)
    b = FT(start=0, n=2, end=8, taken="cond", target=8)

    def test_whole_path(self):
        a, b = self.a, self.b
        self.assertTrue(key(a, b, True))  # Zero is a valid target.
        self.assertIsNone(key(a, b, False))
        self.assertIsNone(key(a, replace(b, split=True), True))
        self.assertIsNone(key(a, replace(b, n=6), True))
        self.assertIsNone(key(a, replace(b, taken="return"), True))
        self.assertIsNone(key(a, replace(b, taken=None), True))  # Incomplete fall-through.
        self.assertIsNone(key(replace(a, target=4096), replace(b, start=4096), True))
        self.assertIsNone(key(replace(a, target=20), replace(b, start=20), True))
        self.assertFalse(scalar(0x0000100F))  # FENCE.I
        self.assertFalse(scalar(0x00008067))  # ret
        self.assertTrue(scalar(0x00008093))  # addi

    def test_delay_and_paths(self):
        a, b = self.a, self.b
        x, y, z = [key(a, replace(b, target=t), True) for t in (8, 10, 12)]
        self.assertEqual(lookup([x, x, x, y, y, x], delay=2), {2, 5})
        self.assertEqual(lookup([x, y, z, x], sets=1, delay=1), set())

    def test_source_switch_and_supply(self):
        stream = [self.a, self.b] * 3
        self.assertEqual(service(stream, set(), {0, 2, 4})[:2], (7, 0))
        self.assertEqual(service(stream, {0, 2, 4}, {0, 2, 4}), (4, 3, 15, 0))
        self.assertEqual(service(stream, {0, 2, 4}, {0, 4}), (5, 2, 10, 2))
        self.assertEqual(service(stream, {0, 2, 4}, {0, 4}, switch=1)[0], 7)
        self.assertEqual(service(stream, {0, 2, 4}, set(), banked=True)[0], 7)

    def test_backpressure_and_partial_windows(self):
        stream = [self.a, self.b] * 100
        ctrl = [False, False, True, False, True] * 100
        self.assertEqual(
            service(stream, set(range(0, 200, 2)), set(range(0, 200, 2)), controls=ctrl)[0],
            rename(ctrl, "c5") + 2,
        )
        self.assertEqual(service([FT(0, n=16), FT(32, n=8)], set(), set())[0], 4)

    def test_dispatch_credits_and_slots(self):
        d = Dispatch([STORE] * 5 + [LOAD] * 3 + [INT] * 8)
        self.assertEqual(d.credit(9), 0)
        self.assertEqual(Dispatch([], partial=True).credit(9), 7)
        d.step(16)
        self.assertEqual(d.pos, 4)  # Four SQ ports.
        d.step(16)
        self.assertEqual(d.pos, 7)  # Two more LD slots after the fifth store.
        d.step(16)
        self.assertEqual(d.pos, 15)
        d = Dispatch([BRANCH] * 16)
        for pos in (8, 8, 10, 12):
            d.step(16)
            self.assertEqual(d.pos, pos)

    def test_checkpoint_cuts(self):
        ctrl = [False, False, True, False, False, False, False, True]
        self.assertEqual(
            [rename(ctrl, m) for m in ("c5", "pipelined", "prefix1", "prefix2")], [3, 2, 2, 1]
        )
        self.assertEqual(bundle(ctrl, 0, 8, 0, False, "prefix1"), (7, 4, False))
        self.assertEqual(rename([True] * 4, "c5"), 7)
        self.assertEqual(rename([False] * 24, "c5"), 4)
        self.assertEqual(rename([False] * 24, "prefix1"), 3)


if __name__ == "__main__":
    unittest.main()
