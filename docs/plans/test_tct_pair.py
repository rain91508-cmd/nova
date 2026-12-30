"""TC-33 banking and optional lane-B hint checks."""
import unittest

from tct_pair import index
from tct_reentry import simulate


class TctPairTest(unittest.TestCase):
    def test_independent_read_banks(self):
        for a in range(0, 1024, 2):
            b = (a ^ 32) + (1 << 14)
            self.assertTrue((index(a, True) ^ index(b, True)) & 16)
            self.assertFalse((index(a, False) ^ index(b, False)) & 16)
        self.assertEqual(len({index(x, True) for x in range(0, 1024, 2)}), 512)

    def test_no_hint_uses_ordinary_eligibility(self):
        short = (0x1000, 3, True, True)
        miss = (0x1040, 4, False, True)
        stream = [short, miss, short]
        self.assertEqual(simulate(stream, 'override')['instructions'], 3)
        result = simulate(stream, 'override', hints=[True, True, False])
        self.assertEqual(result['instructions'], 6)
