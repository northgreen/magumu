#!/usr/bin/env python3
"""回环HTTP和真实PTY：字段规则、YOLO拒绝优先与审批中撤权。"""

from pty_approval import main

if __name__ == "__main__":
    for mode in ("permission", "deny", "deny_wake", "config_deny"):
        main(mode)
