#!/usr/bin/env python3
"""全局 LSP 声明在受限项目中暂缓，批准后保留按需启动语义。"""

import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

from pty_project_trust import BINARY, launch


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-lsp-restricted-") as name:
        temporary = Path(name)
        home = temporary / "home"
        home.mkdir()
        project = temporary / "project"
        (project / ".magumu").mkdir(parents=True)
        binary = temporary / "magumu"
        shutil.copy2(BINARY, binary)
        marker = temporary / "server-started"
        server = temporary / "server.py"
        server.write_text(
            "import os, pathlib, time\n"
            f"pathlib.Path({str(marker)!r}).write_text(str(os.getpid()))\n"
            "time.sleep(2)\n"
        )
        config = temporary / "config/magumu/config.json"
        config.parent.mkdir(parents=True)
        config.write_text(
            json.dumps(
                {
                    "lsp": {
                        "servers": [
                            {
                                "name": "restricted-fixture",
                                "workspace": str(project),
                                "language": "c",
                                "program": sys.executable,
                                "args": [str(server)],
                                "timeout_ms": 500,
                            }
                        ]
                    }
                }
            )
        )
        original = config.read_bytes()
        # 使用白名单环境，用户 shell、配置与状态均留在临时目录。
        env = {
            "PATH": os.environ.get("PATH", os.defpath),
            "HOME": str(home),
            "SHELL": "/bin/sh",
            "ENV": "/dev/null",
            "BASH_ENV": "/dev/null",
            "ZDOTDIR": str(home),
            "XDG_CONFIG_HOME": str(temporary / "config"),
            "XDG_STATE_HOME": str(temporary / "state"),
            "XDG_CACHE_HOME": str(temporary / "cache"),
            "TMPDIR": str(temporary),
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
        }
        launch(binary, project, env, "3")
        assert not marker.exists(), "受限项目启动了 LSP 服务器"
        assert config.read_bytes() == original, "受限选择改写了全局配置"
        launch(binary, project, env, "1", "项目：仅本次信任")
        assert config.read_bytes() == original, "批准后 LSP 声明发生变化"
        assert not marker.exists(), "尚未调用工具就启动了 LSP 服务器"
        print(
            "PASS: global LSP retained; restricted and approved UI visible; "
            "both exited 0; terminal restored; zero LSP starts, "
            "zero active application/server processes; zero model requests"
        )


if __name__ == "__main__":
    main()
