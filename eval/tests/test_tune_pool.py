"""nceval.tune_pool's pure parts and jreal's single-point estimator."""

import math
import unittest
from types import SimpleNamespace

from nceval import jreal, singlepoint, tune_pool

SPECS = {"a.x": (2.0, 0.0, 64.0), "a.n": (3.0, 0.0, 3.0), "a.z": (0.0, 0.0, 10.0)}


class SinglePoint(unittest.TestCase):
    anchor = [{"kbps": 100.0, "psnr_yuv": 30.0}, {"kbps": 200.0, "psnr_yuv": 33.0},
              {"kbps": 400.0, "psnr_yuv": 36.0}]

    def test_on_the_curve_is_zero(self):
        self.assertAlmostEqual(jreal.point_rate_delta(self.anchor, self.anchor[1], "psnr_yuv"), 0)

    def test_same_quality_at_more_rate(self):
        point = {"kbps": 220.0, "psnr_yuv": 33.0}
        self.assertAlmostEqual(jreal.point_rate_delta(self.anchor, point, "psnr_yuv"), 10.0)

    def test_extrapolates_beyond_the_curve(self):
        point = {"kbps": 800.0, "psnr_yuv": 39.0}  # one more doubling: on the line
        self.assertAlmostEqual(jreal.point_rate_delta(self.anchor, point, "psnr_yuv"), 0.0)


class Space(unittest.TestCase):
    def test_trust_region_and_bounds(self):
        domains = tune_pool.read_space("a.x\na.n int\na.z 1 4 # bounded\n", SPECS, {"a.x": 0.1})
        self.assertEqual((domains["a.x"]["low"], domains["a.x"]["high"]), (0.05, 0.2))
        self.assertEqual((domains["a.n"]["low"], domains["a.n"]["high"]), (2.0, 3.0))
        self.assertEqual((domains["a.z"]["low"], domains["a.z"]["high"]), (1.0, 4.0))

    def test_out_of_range_and_too_many(self):
        with self.assertRaises(SystemExit):
            tune_pool.read_space("a.z 1 40\n", SPECS, {})
        names = [f"p{i}" for i in range(tune_pool.MAX_PARAMS + 1)]
        with self.assertRaises(SystemExit):
            tune_pool.read_space("\n".join(names), {n: (1.0, 0.0, 2.0) for n in names}, {})

    def test_widened_only_at_pressed_edges(self):
        domains = {"a.z": {"low": 2.0, "high": 4.0, "kind": "float", "limits": [0.0, 10.0]}}
        front = [SimpleNamespace(params={"a.z": 3.95})]
        out = tune_pool.widened(domains, front)["a.z"]
        self.assertEqual((out["low"], out["high"]), (2.0, 5.0))


class Estimates(unittest.TestCase):
    def test_rung_trend(self):
        rows = {f"c{i}": {"rung": i % 4, "quality": 0.5 * (i % 4)} for i in range(12)}
        change, t = singlepoint.rung_trend(rows)
        self.assertAlmostEqual(change, 1.5)
        self.assertTrue(math.isinf(t) or t > 10)

    def test_agreed_moves(self):
        domains = {"a.x": {"low": 0.0, "high": 10.0, "kind": "float"},
                   "a.n": {"low": 0.0, "high": 10.0, "kind": "int"}}
        moves = tune_pool.agreed_moves({"a.x": 5.0, "a.n": 5.0}, domains,
                                       [{"a.x": 7.0, "a.n": 6.0}, {"a.x": 6.0, "a.n": 4.0}])
        self.assertEqual(moves, {"a.x": 6.0})


if __name__ == "__main__":
    unittest.main()
