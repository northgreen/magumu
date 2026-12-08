#!/usr/bin/env python3
"""真实终端中用slash命令配置YOLO/正则，并观察本地模型工具实际写入"""

from pty_approval import main

if __name__ == "__main__":
    for mode in ("yolo", "regex", "wake"):
        main(mode)
