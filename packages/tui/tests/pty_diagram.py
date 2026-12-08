#!/usr/bin/env python3
"""合成历史的真实VT屏幕验收；不读取应用配置、不连接外部模型"""
import argparse
import codecs
import fcntl
import os
import pty
import select
import signal
import struct
import subprocess
import termios
import time

import pyte


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("fixture", help="diagram_fixture可执行文件")
    args = parser.parse_args()
    master, slave = pty.openpty()
    screen = pyte.Screen(120, 40)
    stream = pyte.Stream(screen)
    decoder = codecs.getincrementaldecoder("utf-8")("replace")
    resize(master, screen, 120, 40)
    process = subprocess.Popen(
        [args.fixture], stdin=slave, stdout=slave, stderr=slave,
        env={"TERM": "xterm-256color", "PATH": os.defpath},
        start_new_session=True,
    )
    os.close(slave)

    def wait(predicate, label):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            if select.select([master], [], [], 0.05)[0]:
                try:
                    data = os.read(master, 65536)
                except OSError:
                    data = b""
                stream.feed(decoder.decode(data))
            text = "\n".join(screen.display)
            if predicate(text):
                return text
            if process.poll() is not None:
                raise AssertionError(f"{label}: 进程退出 {process.returncode}\n{text}")
        raise AssertionError(f"{label}: 超时\n" + "\n".join(screen.display))

    try:
        wait(lambda text: "Start" in text and "flowchart LR" not in text, "闭合图表")
        os.write(master, b"\x1b[200~/diagram-source on\x1b[201~\r")
        wait(lambda text: "flowchart LR" in text and "显示源码" in text, "源码详情")
        os.write(master, b"\x1b[200~/diagram-source off\x1b[201~\r")
        wait(lambda text: "显示图表" in text and "flowchart LR" not in text, "恢复图表")
        resize(master, screen, 80, 40)
        os.killpg(process.pid, signal.SIGWINCH)
        wait(lambda text: "Start" in text and "无法布局" not in text, "窄窗口裁剪")
        os.write(master, b"\x04")
        process.wait(timeout=5)
        assert process.returncode == 0, process.returncode
        print("PASS: Mermaid成图 / 源码切换 / 80列终端缩放 / Ctrl+D恢复终端")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        os.close(master)


def resize(master, screen, columns, rows):
    fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))
    screen.resize(lines=rows, columns=columns)


if __name__ == "__main__":
    main()
