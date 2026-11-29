"""缺少 flock 命令时，以相同 POSIX 文件锁执行构建 argv。"""

import fcntl
import os
import sys


def main():
    """锁描述符由执行进程继承，进程退出后由操作系统释放。"""
    if len(sys.argv) < 3:
        sys.exit("BuildLockError: 需要锁文件和命令 argv")
    flags = os.O_CREAT | os.O_RDWR | getattr(os, "O_NOFOLLOW", 0)
    descriptor = os.open(sys.argv[1], flags, 0o600)
    fcntl.flock(descriptor, fcntl.LOCK_EX)
    os.set_inheritable(descriptor, True)
    os.execvp(sys.argv[2], sys.argv[2:])


if __name__ == "__main__":
    try:
        main()
    except OSError as error:
        sys.exit(f"BuildLockError: {error}")
