"""真实SIGTERM须回收业务probe创建的独立进程组。"""

import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path


class NativeCancellationTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform == "linux", "Linux /proc ownership probe")
    def test_sigterm_reaps_detached_native_probe(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            pidfile = root / "probe.pid"
            probe = root / "probe"
            probe.write_text(
                f"#!{sys.executable}\n"
                "import os, pathlib, time\n"
                f"pathlib.Path({str(pidfile)!r}).write_text(str(os.getpid()))\n"
                "time.sleep(120)\n"
            )
            probe.chmod(0o700)
            output = root / "result.json"
            script = Path(__file__).with_name("performance_native.py")
            process = subprocess.Popen(
                [
                    sys.executable,
                    str(script),
                    "--probe",
                    str(probe),
                    "--binary",
                    sys.executable,
                    "--output",
                    str(output),
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            child = None
            try:
                deadline = time.monotonic() + 5
                while not pidfile.exists() and time.monotonic() < deadline:
                    time.sleep(0.01)
                self.assertTrue(pidfile.exists(), "probe did not start")
                child = int(pidfile.read_text())
                self.assertEqual(os.getpgid(child), child)
                process.send_signal(signal.SIGTERM)
                process.communicate(timeout=5)
                self.assertEqual(process.returncode, 130)
                self.assertFalse(Path(f"/proc/{child}").exists())
                self.assertEqual(
                    json.loads(output.read_text())["status"], "error"
                )
            finally:
                if process.poll() is None:
                    process.kill()
                    process.communicate()
                if child is not None:
                    try:
                        os.killpg(child, signal.SIGKILL)
                    except ProcessLookupError:
                        pass


if __name__ == "__main__":
    unittest.main()
