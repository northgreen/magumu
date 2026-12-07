#!/usr/bin/env python3
"""仅在isolated_images.py私有Wayland服务运行Kitty，捕获真实终端渲染器画面"""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import struct
import zlib


def png():
    def chunk(kind, data):
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data))
        )

    width, height = 160, 80
    rows = b"".join(b"\0" + b"\xff\x40\x80" * width for _ in range(height))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(rows))
        + chunk(b"IEND", b"")
    )


def main():
    assert os.environ.get("MAGUMU_PRIVATE_DISPLAY") == "1"
    with tempfile.TemporaryDirectory(prefix="magumu-kitty-renderer-") as folder:
        root = Path(folder)
        config = root / "config.json"
        config.write_text(
            json.dumps(
                {
                "roles": [{"name": "reader", "system_prompt": "test", "tools": []}],
                "images": {"protocol": os.environ.get("MAGUMU_GRAPHICAL_PROTOCOL", "auto")},
                "providers": [{
                    "name": "local", "adapter": "openai-responses",
                    "endpoint": "http://127.0.0.1:1/responses",
                    "models": [{"name": "vision", "model": "vision",
                        "context_length": 64000, "max_output_tokens": 1024,
                        "input_modalities": ["text", "image"]}],
                }],
                }
            )
        )
        socket = root / "kitty.sock"
        env = {
            **os.environ,
            "XDG_STATE_HOME": str(root / "state"),
            "LIBGL_ALWAYS_SOFTWARE": "1",
        }
        binary = os.environ["MAGUMU_TEST_BINARY"]
        owner = subprocess.Popen(
            ["wl-copy", "--foreground", "--type", "image/png"],
            stdin=subprocess.PIPE,
            env=env,
        )
        owner.stdin.write(png())
        owner.stdin.close()
        with (root / "kitty.log").open("w+") as log:
            process = subprocess.Popen(
                [
                "kitty",
                    "--config",
                    "NONE",
                    "--listen-on",
                    f"unix:{socket}",
                    "--override",
                    "allow_remote_control=yes",
                    "--override",
                    "confirm_os_window_close=0",
                    "--override",
                    "enable_audio_bell=no",
                    binary,
                    "--config",
                    str(config),
                    "--memory",
                    "--no-log",
                    "--workspace",
                    str(root),
                ],
                env=env,
                stdout=log,
                stderr=log,
            )

            def control(*args):
                return subprocess.run(
                    ["kitty", "@", "--to", f"unix:{socket}", *args],
                    env=env,
                    capture_output=True,
                    text=True,
                    timeout=5,
                )

            try:
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    if process.poll() is not None:
                        log.seek(0)
                        raise AssertionError(log.read())
                    if socket.exists() and "MAGUMU" in control("get-text").stdout:
                        break
                    time.sleep(0.1)
                else:
                    raise AssertionError("隔离Kitty启动超时：" + control("get-text").stdout)
                control("send-key", "alt+v").check_returncode()
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    if "[附件1" in control("get-text").stdout:
                        break
                    time.sleep(0.05)
                else:
                    raise AssertionError(control("get-text").stdout)
                time.sleep(1)
                path = os.environ.get("MAGUMU_IMAGE_SCREENSHOT")
                if path:
                    subprocess.run(["grim", path], env=env, check=True, timeout=5)
                control("send-key", "ctrl+d").check_returncode()
                process.wait(timeout=15)
                assert process.returncode == 0
                print("隔离Wayland上的真实Kitty渲染器粘贴/退出通过")
            finally:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=5)
                owner.terminate()
                owner.wait(timeout=5)


if __name__ == "__main__":
    main()
