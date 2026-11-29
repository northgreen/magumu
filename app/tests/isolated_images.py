#!/usr/bin/env python3
"""在独立headless Sway中执行真实Wayland剪贴板和PTY，完全隔离用户显示服务"""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


def main():
    for tool in ("sway", "wl-copy", "wl-paste"):
        if not shutil.which(tool):
            raise SystemExit(f"缺少隔离后端依赖：{tool}")
    with tempfile.TemporaryDirectory(prefix="magumu-images-display-") as folder:
        root = Path(folder)
        runtime = root / "runtime"
        runtime.mkdir(mode=0o700)
        config = root / "sway.conf"
        config.write_text("output HEADLESS-1 resolution 1280x720\n")
        env = {
            **os.environ,
            "XDG_RUNTIME_DIR": str(runtime),
            "WLR_BACKENDS": "headless",
            "WLR_LIBINPUT_NO_DEVICES": "1",
            "WLR_RENDERER": "pixman",
        }
        env.pop("WAYLAND_DISPLAY", None)
        env.pop("DISPLAY", None)
        with (root / "sway.log").open("w+") as log:
            process = subprocess.Popen(
                ["sway", "--unsupported-gpu", "--config", str(config)],
                env=env,
                stdout=log,
                stderr=log,
            )
            try:
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    sockets = list(runtime.glob("wayland-*"))
                    sockets = [path for path in sockets if path.is_socket()]
                    if sockets:
                        break
                    if process.poll() is not None:
                        log.seek(0)
                        raise AssertionError(log.read())
                    time.sleep(0.03)
                assert sockets, "隔离Sway启动超时"
                env["WAYLAND_DISPLAY"] = sockets[0].name
                env["MAGUMU_ISOLATED_CLIPBOARD"] = "wayland"
                script = Path(__file__).with_name("pty_images.py")
                for protocol in ("disabled", "kitty"):
                    subprocess.run(
                        ["python3", str(script)],
                        env={**env, "MAGUMU_IMAGE_PROTOCOL": protocol,
                            "MAGUMU_IMAGE_READ": "1"},
                        check=True,
                        timeout=120,
                    )
                if os.environ.get("MAGUMU_IMAGE_SCREENSHOT"):
                    subprocess.run(
                        ["python3", str(script.with_name("graphical_images.py"))],
                        env={**env, "MAGUMU_PRIVATE_DISPLAY": "1"},
                        check=True, timeout=90,
                    )
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
