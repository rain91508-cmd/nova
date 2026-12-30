"""Sparse B direction coverage only. BTB class, identity and suffix checks are separate."""
from itertools import product
import unittest


def sparse_stop(conditionals, forced, valid, taken, start, width=16):
    """Return terminal slot, width for fall-through, or None for full replay."""
    eligible = ((1 << width) - 1) & ~((1 << start) - 1)
    missing = conditionals & ~valid
    stops = (missing | forced | (conditionals & valid & taken)) & eligible
    if not stops:
        return width
    first = stops & -stops
    return None if first & missing else first.bit_length() - 1


def reference(kinds, key, direction, start):
    # Vary every unobserved conditional. A unique terminal needs no extra direction.
    unknown = [i for i, kind in enumerate(kinds) if kind == "cond" and i != key]
    answers = set()
    for bits in product((False, True), repeat=len(unknown)):
        values = dict(zip(unknown, bits))
        values[key] = direction
        terminal = len(kinds)
        for i in range(start, len(kinds)):
            if kinds[i] == "jump" or (kinds[i] == "cond" and values[i]):
                terminal = i
                break
        answers.add(terminal)
    return answers.pop() if len(answers) == 1 else None


class SparseTest(unittest.TestCase):
    def test_every_four_slot_window(self):
        for kinds in product(("plain", "jump", "cond"), repeat=4):
            cond = sum(1 << i for i, kind in enumerate(kinds) if kind == "cond")
            jump = sum(1 << i for i, kind in enumerate(kinds) if kind == "jump")
            for key, start, taken in product(range(-1, 4), range(5), (False, True)):
                valid = 0 if key < 0 else 1 << key
                got = sparse_stop(cond, jump, valid, valid if taken else 0, start, 4)
                self.assertEqual(got, reference(kinds, key, taken, start))

    def test_absolute_slots(self):
        for slot in range(16):
            key = 1 << slot
            self.assertEqual(sparse_stop(key, 0, key, key, 0), slot)
            self.assertEqual(sparse_stop(key, 0, key, 0, 0), 16)
            self.assertIsNone(sparse_stop(key, 0, 0, 0, 0))

    def test_override_exposes_unread_key(self):
        key, later = 1 << 6, 1 << 9
        self.assertEqual(sparse_stop(key | later, 0, key, key, 4), 6)
        self.assertIsNone(sparse_stop(key | later, 0, key, 0, 4))
        self.assertEqual(sparse_stop(key | later, 1 << 8, key, 0, 4), 8)
        self.assertIsNone(sparse_stop(key | later, 0, later, later, 4))


if __name__ == "__main__":
    unittest.main()
