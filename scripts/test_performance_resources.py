"""Resource baselines retain their own dimensions and comparison direction."""

import unittest

from performance_baseline.comparison import compare
from performance_baseline.contracts import calibration
from performance_baseline.scenarios import business
from performance_baseline.storage import Failure
from test_performance_baseline import baseline, collected, scenario


def resource_scenario(value=0, unit="bytes", direction="lower"):
    doc = scenario()
    doc["identity"]["measurement_protocol"] = "business-samples-v2"
    doc["raw_samples"] = {"resident": {"unit": unit, "values": [value] * 100}}
    doc["metrics"].append(
        {
            "id": "resident",
            "unit": unit,
            "statistic": "max",
            "value": value,
            "sample_key": "resident",
            "sample_count": 100,
            "reference_unit": None,
            "resolution": 1,
            "direction": direction,
        }
    )
    return business(doc)


def measured(value=0, direction="lower"):
    doc = collected()
    doc["business"] = resource_scenario(value, direction=direction)
    doc["calibration"] = calibration(doc["before"], doc["after"], doc["business"])
    return doc


class ResourceContracts(unittest.TestCase):
    def test_resources_keep_absolute_units(self):
        doc = measured(4096)
        metric = doc["calibration"]["metrics"][-1]
        self.assertEqual(metric["value"], 4096)
        self.assertIsNone(metric["normalized"])

    def test_zero_baseline_one_byte_growth_detected(self):
        old = baseline()
        old["collects"] = [measured() for _ in range(5)]
        result = compare(old, [measured(1) for _ in range(3)])
        self.assertEqual(result["verdict"], "regression")
        self.assertEqual(result["metrics"][-1]["unit"], "bytes")

    def test_higher_capacity_and_information_do_not_regress_on_increase(self):
        for direction in ("higher", "informational"):
            old = baseline()
            old["collects"] = [measured(10, direction) for _ in range(5)]
            result = compare(old, [measured(20, direction) for _ in range(3)])
            self.assertEqual(result["verdict"], "pass")

    def test_resource_with_time_reference_is_rejected(self):
        doc = resource_scenario()
        doc["metrics"][-1]["reference_unit"] = "Us"
        with self.assertRaises(Failure):
            business(doc)

    def test_mismatched_raw_resource_unit_is_rejected(self):
        doc = resource_scenario()
        doc["raw_samples"]["resident"]["unit"] = "count"
        with self.assertRaises(Failure):
            business(doc)

    def test_resource_absolute_limit_checked(self):
        old = baseline()
        values = [measured(10) for _ in range(5)]
        candidates = [measured(11) for _ in range(3)]
        for doc in values + candidates:
            doc["business"]["metrics"][-1]["absolute_limit"] = 10
            doc["calibration"] = calibration(
                doc["before"], doc["after"], doc["business"]
            )
        old["collects"] = values
        self.assertEqual(compare(old, candidates)["verdict"], "regression")


if __name__ == "__main__":
    unittest.main()
