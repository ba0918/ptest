import unittest

from results import compare, growth, order, summarize, summary
from workloads import fixture, validate


class Results(unittest.TestCase):
    def test_interleaves_paired_runs(self):
        self.assertEqual(list(order(3)), [(0, 1), (1, 0), (0, 1)])

    def test_nearest_rank_p95_and_median(self):
        self.assertEqual(summary(range(20, 0, -1)), {"median": 10.5, "p95": 19})

    def test_requires_consistent_pairs_and_material_change(self):
        self.assertEqual(compare([10] * 5, [8] * 5)["verdict"], "improved")
        self.assertEqual(
            compare([10] * 5, [8] * 5, higher=True)["verdict"], "regressed"
        )
        self.assertEqual(compare([10] * 5, [9.9] * 5)["verdict"], "stable")
        self.assertEqual(compare([10] * 5, [8, 8, 8, 11, 11])["verdict"], "uncertain")
        self.assertEqual(compare([10], [8])["verdict"], "uncertain")

    def test_zero_baseline_has_no_percentage(self):
        self.assertIsNone(compare([0] * 5, [1] * 5)["percent"])

    def test_growth_compares_sizes_within_each_revision(self):
        small = summarize("run", 10, [[{"wall_ms": 1}], [{"wall_ms": 2}]], 5)
        large = summarize("run", 20, [[{"wall_ms": 4}], [{"wall_ms": 5}]], 5)
        self.assertEqual(
            growth(small, large),
            {
                "case": "run",
                "metric": "wall_ms",
                "from": 10,
                "to": 20,
                "before": 4,
                "after": 2.5,
            },
        )

    def test_cutoff_includes_exact_threshold_and_four_of_five_pairs(self):
        self.assertEqual(compare([100] * 5, [95] * 4 + [110])["verdict"], "improved")
        self.assertEqual(compare([100] * 5, [95] * 5, threshold=6)["verdict"], "stable")


class Inputs(unittest.TestCase):
    def test_scales_test_cases_and_source_files(self):
        files = fixture(4)
        self.assertEqual(sum(p.startswith("src/") for p in files), 4)
        self.assertEqual(files, fixture(4))

    def test_does_not_reward_skipped_work(self):
        with self.assertRaises(ValueError):
            validate("run", 10, '{"type":"summary","passed":0,"total":0}')
        with self.assertRaises(ValueError):
            validate("coverage", 10, "")
        with self.assertRaises(ValueError):
            validate("fuzz", 10, '{"type":"summary","trials":0}')
