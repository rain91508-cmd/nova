"""Directed tests for the TC-25 through TC-29 diagnostic models."""
import unittest

from dispatch_admission import simulate
from dispatch_ports import VECTOR, simulate as port_sim
from rename_selection import grouped, replay
from trace_delivery import INT, BRANCH, FP, LOAD, STORE, Dispatch


class RenameDispatchTest(unittest.TestCase):
    def test_fp_and_vector_limits(self):
        def run(kinds):
            return port_sim(kinds, (6, 3, 6), fp=3, vector=2)
        self.assertEqual(run([INT, BRANCH, LOAD, FP, VECTOR, FP, VECTOR, FP])['cycles'], 2)
        self.assertEqual(run([FP]*4 + [VECTOR]*2)['fp_ports'], 1)
        self.assertEqual(run([VECTOR]*3 + [FP]*3)['vector_ports'], 1)
        self.assertEqual(run([VECTOR]*8)['cycles'], 5)
        self.assertGreater(run([VECTOR]*32)['vector_full'], 0)
        self.assertGreater(run([FP]*48)['fp_full'], 0)

    def test_ordered_iq_limits(self):
        limits = (6, 3, 6)
        self.assertEqual(port_sim([INT]*6 + [BRANCH]*2, limits)['cycles'], 2)
        self.assertEqual(port_sim([INT]*7 + [BRANCH], limits)['int_ports'], 1)
        self.assertEqual(port_sim([BRANCH]*4 + [INT]*4, limits)['branch_ports'], 1)
        self.assertEqual(port_sim([STORE]*3 + [INT]*5, limits)['cycles'], 2)
        crossing = port_sim([STORE, STORE, LOAD, STORE, INT], limits)
        self.assertEqual((crossing['cycles'], crossing['mem_ports']), (3, 1))

    def test_skip_direct(self):
        for branch in (0x63, 0x8067, 0x100e7):
            words = [0xef, 0x13, branch]
            self.assertEqual(replay(words, 'grouped_skip_direct')['exact_cond_or_indirect'], 1)
            self.assertEqual(replay(words, 'grouped')['exact_cond_or_indirect'], 0)

    def test_full_pool_then_interval(self):
        flags = [True, False, True, False]
        self.assertEqual(grouped(flags, 0, 4, 15, slot_available=False), (1, 16, None))
        self.assertEqual(grouped(flags, 1, 4, 16, slot_available=False), (1, 16, None))
        self.assertEqual(grouped(flags, 1, 4, 16), (4, 2, 1))

    def test_forced_and_ordinary(self):
        flags = [True] * 8
        self.assertEqual(grouped(flags, 0, 8, 0, slot_available=False), (8, 8, None))
        self.assertEqual(grouped(flags, 0, 8, 0, slot_available=False, forced=True), (0, 0, None))
        self.assertEqual(grouped(flags, 0, 8, 0, forced=True), (8, 7, 0))

    def test_dispatch_visibility(self):
        for reg in (False, True):
            self.assertEqual(simulate([INT]*8, 8, True, reg)['cycles'], 1 + int(reg))
        d = Dispatch([BRANCH]*32, partial=True)
        d.step(8)
        d.step(16)
        self.assertEqual(d.credit(24), 0)
        d.step(24)
        self.assertEqual(d.credit(24), 2)
