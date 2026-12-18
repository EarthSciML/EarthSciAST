import tempfile
import unittest
from pathlib import Path

from report import cheap_seconds, rust_tables


class AttributionTests(unittest.TestCase):
    def test_jump_arms_omit_the_split_with_or_without_a_profile(self):
        census = {
            "operations": {"Mul": 100},
            "arithmetic": 100,
            "arithmetic_per_cell": 100,
            "dispatches": 3,
            "behind_jumps": 100,
        }
        runs = {
            "model": {
                "rows": [
                    {"entry": "cells", "width": w, "seconds_per_call": w * 1e-6, "census": census}
                    for w in (1, 59)
                ]
            }
        }
        with tempfile.TemporaryDirectory() as perf:
            Path(perf, "model.cells.1.dso").write_text("  15.0%  libm.so.6\n")
            for profile in (None, perf):
                with self.subTest(profile=profile):
                    lines, verdicts = rust_tables(
                        runs, {"Exp": 10, "Mul": 1}, ["model"], [1, 59], profile
                    )
                    self.assertFalse(verdicts)
                    self.assertIn("jump-dependent | jump-dependent", "\n".join(lines))

    def test_libm_profile_covers_trigonometric_ops(self):
        census = {"operations": {"Sin": 10, "Cos": 10, "Atan2": 10, "Mul": 3}}
        self.assertAlmostEqual(cheap_seconds(census, {"Exp": 10, "Mul": 2}), 6e-9)


if __name__ == "__main__":
    unittest.main()
