"""单核配额保留可用Us，明确表达不可用的协作参考。"""

import copy
import unittest

from performance_baseline.comparison import compare
from performance_baseline.contracts import calibration, meter
from performance_baseline.storage import Failure
from test_performance_baseline import baseline, collected, reference, scenario


def limited_reference(unknown=False):
    value = reference()
    for sample in value["samples"]:
        if sample["group"] == "cooperation":
            sample.update(
                status="unsupported",
                threads=2,
                reason="affinity, quota or requested thread limit",
                raw_ns=[],
                raw_batch_ns=[],
                median_ns=None,
                mad_ns=None,
                correctness=False,
            )
    value["units_ns"].update(Uq=None, Up_2=None, Up_independent_2=None)
    if unknown:
        value["environment"].update(
            quota=None,
            quota_known=False,
            quota_reason="quota unavailable; conservative single thread",
        )
    return meter(value)


def limited_collect(value):
    result = copy.deepcopy(value)
    result["before"] = limited_reference(True)
    result["after"] = limited_reference(True)
    result["calibration"] = calibration(
        result["before"], result["after"], result["business"]
    )
    return result


class QuotaReferenceTests(unittest.TestCase):
    def test_native_error_codes_survive_offline_parse(self):
        for status, code in (("error", 4), ("incomplete", 130)):
            value = reference()
            value.update(status=status, exit_code=code)
            with self.assertRaises(Failure) as error:
                meter(value)
            self.assertEqual(error.exception.code, code)

    def test_single_core_keeps_us_and_marks_cooperation_null(self):
        reference = limited_reference()
        result = calibration(reference, reference, scenario())
        self.assertAlmostEqual(result["units_ns"]["Us"], 100)
        self.assertIsNone(result["units_ns"]["Uq"])

    def test_business_cannot_reference_unavailable_cooperation(self):
        reference = limited_reference()
        business = scenario()
        business["metrics"][0]["reference_unit"] = "Uq"
        with self.assertRaises(Failure):
            calibration(reference, reference, business)

    def test_required_base_group_still_rejects_unsupported(self):
        value = reference()
        value["samples"][0].update(
            status="unsupported", reason="quota unavailable", threads=2
        )
        with self.assertRaises(Failure) as error:
            meter(value)
        self.assertEqual(error.exception.code, 6)

    def test_unknown_quota_is_inconclusive_for_strict_comparison(self):
        old = baseline()
        old["collects"] = [limited_collect(x) for x in old["collects"]]
        candidates = [limited_collect(collected()) for _ in range(3)]
        result = compare(old, candidates)
        self.assertEqual(result["verdict"], "inconclusive")


if __name__ == "__main__":
    unittest.main()
