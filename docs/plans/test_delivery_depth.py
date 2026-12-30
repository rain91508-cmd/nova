"""Credit conservation and saturation checks for the TC-32 model."""
import unittest

from delivery_depth import Delivery
from dispatch_ports import simulate
from trace_delivery import INT


class DeliveryTest(unittest.TestCase):
    def test_registered_boundary_and_partial_acceptance(self):
        d = Delivery(16, 2)
        self.assertEqual([d.step(n) for n in (8, 3, 0, 8, 8, 8)], [0, 3, 0, 8, 8, 0])

    def test_minimum_full_rate_capacity(self):
        for delay in (1, 2, 3):
            d = Delivery(8 * (delay + 1), delay)
            self.assertEqual(d.step(8), 0)
            self.assertEqual([d.step(8) for _ in range(40)], [8] * 40)
            small = Delivery(8 * delay, delay)
            self.assertLess(sum(small.step(8) for _ in range(41)), 320)

    def test_slow_path_and_final_drain(self):
        d = Delivery(16, 2, supply=4)
        self.assertEqual([d.step(8) for _ in range(8)], [0] + [4]*7)
        self.assertEqual(simulate([INT]*9, delivery=Delivery(24, 2))['cycles'], 4)
