"""可选硬件诊断的波动应保留证据，并独立于基础参考单位。"""

import copy
import unittest

from performance_baseline.comparison import compare
from performance_baseline.contracts import calibration, meter
from test_performance_baseline import baseline, collected, reference, scenario


def optional_reference(document, time_ns):
    """构造具有独立可选向量路径的有效参考结果。"""
    value = copy.deepcopy(document)
    sample = copy.deepcopy(value["samples"][2])
    sample.update(
        id="vector.optional",
        required=False,
        median_ns=time_ns,
        raw_ns=[time_ns] * 9,
        raw_batch_ns=[time_ns * sample["batch_repeats"]] * 9,
    )
    value["samples"].append(sample)
    return meter(value)


def optional_collect(value, optional_ns):
    """相同业务与基础参考，只有可选硬件诊断改变。"""
    result = copy.deepcopy(value)
    result["before"] = optional_reference(result["before"], optional_ns)
    result["after"] = optional_reference(result["after"], optional_ns)
    result["calibration"] = calibration(
        result["before"], result["after"], result["business"]
    )
    return result


class OptionalReferenceTests(unittest.TestCase):
    def test_optional_drift_is_recorded_without_changing_us(self):
        first = optional_reference(reference(), 100)
        second = optional_reference(reference(), 1000)
        result = calibration(first, second, scenario())
        self.assertAlmostEqual(result["units_ns"]["Us"], 100)
        self.assertEqual(result["drift"]["vector.optional"], 9)

    def test_optional_shift_does_not_invalidate_required_baseline(self):
        old = baseline()
        old["collects"] = [optional_collect(x, 100) for x in old["collects"]]
        candidates = [optional_collect(collected(), 1000) for _ in range(3)]
        self.assertEqual(compare(old, candidates)["verdict"], "pass")


if __name__ == "__main__":
    unittest.main()
