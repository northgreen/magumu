"""Predeclared calibration domains preserve independent clock identities."""

import unittest

from performance_baseline.contracts import calibration, meter
from performance_baseline.storage import Failure
from test_performance_baseline import reference, scenario


def cpu_reference():
    value = reference()
    value["configuration"].update(
        profile="cpu-single",
        threads=1,
        measurement_clock="CLOCK_THREAD_CPUTIME_ID",
        selected_domains=["integer", "floating", "vector", "control", "memory"],
    )
    value["identity"]["measurement_protocol"] = "cpu-single-v1"
    for sample in value["samples"]:
        if sample["group"] in ("parallel", "cooperation"):
            sample.update(
                status="unsupported",
                required=False,
                reason="reference domain not selected",
                median_ns=None,
                mad_ns=None,
                raw_ns=[],
                raw_batch_ns=[],
                correctness=False,
            )
    value["units_ns"].update(Uq=None, Up_1=None)
    return meter(value)


class ReferenceDomainTests(unittest.TestCase):
    def test_cpu_domain_keeps_complete_us_without_claiming_up_uq(self):
        value = cpu_reference()
        result = calibration(value, value, scenario())
        self.assertAlmostEqual(result["units_ns"]["Us"], 100)
        self.assertIsNone(result["units_ns"]["Uq"])
        self.assertIsNone(result["units_ns"]["Up_1"])

    def test_wall_and_cpu_protocol_cannot_be_mixed(self):
        with self.assertRaises(Failure) as error:
            calibration(reference(), cpu_reference(), scenario())
        self.assertEqual(error.exception.code, 8)

    def test_omitted_memory_domain_is_not_a_usable_us(self):
        value = cpu_reference()
        value["samples"] = [
            sample for sample in value["samples"] if sample["group"] != "memory"
        ]
        with self.assertRaises(Failure):
            meter(value)


if __name__ == "__main__":
    unittest.main()
