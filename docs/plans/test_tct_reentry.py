"""Directed checks for TC-33 selection and TC-34 delivery feedback."""
import unittest

from tct_reentry import DeliveryRun, simulate


class DeliveryRunTest(unittest.TestCase):
    def test_stalls_split_and_no_repeated_reward(self):
        r = DeliveryRun()
        self.assertIsNone(r.step(start=0, completed=7))
        for _ in range(8):
            self.assertIsNone(r.step())
        self.assertEqual(r.step(completed=1), (0, 1))
        self.assertIsNone(r.step(completed=8))
        self.assertIsNone(r.step(decode=True))

    def test_short_run_waits_for_decode(self):
        r = DeliveryRun()
        self.assertIsNone(r.step(start=511))
        self.assertIsNone(r.step(completed=1))
        self.assertIsNone(r.step())
        self.assertEqual(r.step(decode=True), (511, -1))
        self.assertIsNone(r.step(decode=True))

    def test_redirect_priority_and_no_rollback(self):
        r = DeliveryRun()
        r.step(start=3, completed=4)
        self.assertIsNone(r.step(completed=4, cancel=True))
        self.assertIsNone(r.step(decode=True))
        self.assertEqual(r.step(start=2, completed=8), (2, 1))
        self.assertIsNone(r.step(cancel=True))
        r.step(start=4, completed=2)
        self.assertIsNone(r.step(decode=True, cancel=True))


class TctReentryTest(unittest.TestCase):
    short = (0x1000, 3, True, True)
    long = (0x1000, 8, True, True)
    miss = (0x1040, 4, False, True)

    def test_suppressed_then_long(self):
        stream = [self.short, self.miss, self.long, self.miss]
        self.assertEqual(simulate(stream, 'sample')['instructions'], 3)
        r = simulate(stream, 'override')
        self.assertEqual((r['overrides'], r['instructions'], r['short']), (1, 11, 1))

    def test_periodic_retry_and_continuation(self):
        continuation = (0x1006, 5, True, False)
        stream = [self.short, self.miss] * 17 + [self.short, continuation, self.miss]
        r = simulate(stream, 'override', period=16)
        self.assertEqual((r['samples'], r['skips'], r['short']), (1, 16, 2))
        r = simulate([self.short, self.miss] * 16 + [self.short, continuation, self.miss], 'override')
        self.assertEqual((r['samples'], r['long'], r['short']), (1, 1, 1))

    def test_ineligible_and_no_duplicate_reward(self):
        self.assertEqual(simulate([(0x1006, 8, True, False)], 'override')['entries'], 0)
        r = simulate([self.long, self.long, self.miss], 'override')
        self.assertEqual((r['long'], r['entries'], r['short']), (1, 1, 0))
