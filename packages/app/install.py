"""通过候选校验和单一 current 指针管理本地安装。"""

import argparse
import fcntl
import json
import os
import shutil
import stat
import subprocess
import sys
import uuid
from contextlib import ExitStack, contextmanager
from pathlib import Path

# 安装器也在发布清单内；导入其邻接模块时须保持发布根的文件集合原样。
sys.dont_write_bytecode = True

from installation_validation import validate_candidate
from release_inventory import RUNTIME_LOCK, DistributionError, read_json, verify

LINKS = {
    "magumu": "../lib/magumu/current/magumu",
    "magumu-diagram-worker": "../lib/magumu/current/magumu-diagram-worker",
}
OWNER = {"format": 1, "product": "magumu", "links": LINKS}


def directory(path):
    """逐层创建目录，同时拒绝任何符号链接或文件父级。"""
    if path.is_symlink():
        raise DistributionError(f"安装目录含符号链接：{path}")
    if path.exists():
        if not path.is_dir():
            raise DistributionError(f"安装目录被文件占用：{path}")
        if path.parent != path:
            directory(path.parent)
        return
    directory(path.parent)
    path.mkdir()


def install_root(prefix, destdir):
    """PREFIX 是绝对运行路径，DESTDIR 仅影响暂存位置。"""
    if not prefix.is_absolute() or ".." in prefix.parts:
        raise DistributionError("PREFIX 须为绝对规范路径")
    if not destdir:
        return prefix
    staging = Path(destdir).absolute()
    if ".." in staging.parts:
        raise DistributionError("DESTDIR 须为规范路径")
    return staging / prefix.relative_to(prefix.anchor)


@contextmanager
def installation_lock(root):
    """安装与卸载共享前缀内锁，互斥覆盖候选校验和指针切换。"""
    directory(root)
    path = root / "install.lock"
    flags = os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
    descriptor = os.open(path, flags, 0o600)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        yield
    finally:
        os.close(descriptor)


def ownership(root, create=False):
    """专用目录只有明确所有权标记才可被安装器修改。"""
    path = root / "installation.json"
    if path.exists() or path.is_symlink():
        document = read_json(path)
        if document != OWNER or type(document.get("format")) is not int:
            raise DistributionError("安装所有权清单无效")
        return
    if not create:
        raise DistributionError("安装所有权清单缺失")
    if {p.name for p in root.iterdir()} != {"install.lock"}:
        raise DistributionError("安装目录已有未知内容，拒绝接管")
    with path.open("x", encoding="utf-8") as stream:
        json.dump(OWNER, stream, ensure_ascii=False, indent=2)
        stream.write("\n")


def check_links(prefix):
    """先检查全部命令路径，已有用户文件绝不覆盖。"""
    directory(prefix / "bin")
    for name, expected in LINKS.items():
        path = prefix / "bin" / name
        if path.is_symlink() and os.readlink(path) == expected:
            continue
        if path.exists() or path.is_symlink():
            raise DistributionError(f"命令路径已有其他文件：{path}")


def active_release(root):
    """只接受指向受管 releases 直接子目录的相对链接。"""
    current = root / "current"
    if not current.exists() and not current.is_symlink():
        return None
    if not current.is_symlink():
        raise DistributionError("current 须为安装器管理的符号链接")
    target = Path(os.readlink(current))
    if len(target.parts) != 2 or target.parts[0] != "releases":
        raise DistributionError("current 链接越过受管发布目录")
    if target.parts[1] in (".", ".."):
        raise DistributionError("current 发布身份无效")
    release = root / target
    if release.is_symlink() or not release.is_dir():
        raise DistributionError("当前发布目录缺失或被链接替换")
    return release


def sync_directory(path):
    """同步目录项，保证切换前的发布内容已经落盘。"""
    descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def sync_release(root):
    """先同步常规文件，再按子目录到根目录顺序同步目录项。"""
    directories = [root]
    for path in root.rglob("*"):
        if path.is_dir():
            directories.append(path)
            continue
        with path.open("rb") as stream:
            os.fsync(stream.fileno())
    for path in sorted(directories, key=lambda p: len(p.parts), reverse=True):
        sync_directory(path)


def restore_pointer(previous, temporary, old_target):
    """发布失败时恢复原链接；首次安装则撤回本次入口。"""
    if old_target is None:
        previous.unlink()
        return
    temporary.symlink_to(old_target)
    os.replace(temporary, previous)


def publish(root, candidate, prefix):
    """单次原子替换 current；失败时回收本次新增的入口。"""
    check_links(prefix)
    created = []
    temporary = root / (".current-" + uuid.uuid4().hex)
    previous = root / "current"
    old_target = os.readlink(previous) if previous.is_symlink() else None
    switched = False
    committed = False
    try:
        for name, target in LINKS.items():
            path = prefix / "bin" / name
            if not path.is_symlink():
                path.symlink_to(target)
                created.append(path)
        sync_directory(prefix / "bin")
        temporary.symlink_to("releases/" + candidate.name)
        os.replace(temporary, previous)
        switched = True
        sync_directory(root)
        committed = True
    finally:
        temporary.unlink(missing_ok=True)
        if not committed:
            try:
                if switched:
                    restore_pointer(previous, temporary, old_target)
            finally:
                temporary.unlink(missing_ok=True)
                for path in created:
                    path.unlink()


def install(release, prefix):
    """候选完整校验成功后切换；旧发布保持可供在途进程使用。"""
    release = release.absolute()
    verify(release)
    root = prefix / "lib/magumu"
    with installation_lock(root):
        ownership(root, create=True)
        check_links(prefix)
        active_release(root)
        releases = root / "releases"
        directory(releases)
        candidate = releases / uuid.uuid4().hex
        try:
            shutil.copytree(release, candidate, symlinks=True)
            validate_candidate(candidate)
            sync_release(candidate)
            sync_directory(releases)
            publish(root, candidate, prefix)
        except BaseException:
            # 切换后 fsync 失败时仍保留已生效的发布，避免留下悬空入口。
            if active_release(root) != candidate and candidate.exists():
                shutil.rmtree(candidate)
            raise


def managed_releases(root):
    """卸载前完整校验所有受管发布，遇到用户修改时保留现场。"""
    known = {"current", "releases", "installation.json", "install.lock"}
    unknown = {path.name for path in root.iterdir()} - known
    if unknown:
        raise DistributionError(f"安装目录含额外内容：{sorted(unknown)}")
    directory(root / "releases")
    result = []
    for path in sorted((root / "releases").iterdir()):
        if path.is_symlink() or not path.is_dir():
            raise DistributionError(f"发布目录被替换：{path}")
        verify(path)
        result.append(path)
    return result


def remove_release(release):
    """只删除清单内文件及其空父目录，额外目录保持原样。"""
    document = verify(release)
    directories = set()
    for name in document["files"]:
        path = release / name
        path.unlink()
        parent = path.parent
        while parent != release:
            directories.add(parent)
            parent = parent.parent
    (release / "release-manifest.json").unlink()
    for path in sorted(directories, key=lambda p: len(p.parts), reverse=True):
        path.rmdir()
    release.rmdir()


@contextmanager
def idle_release(release):
    """先取得独占发布租约，存活宿主必须自行完成原 Application 关闭。"""
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    flags |= getattr(os, "O_NONBLOCK", 0)
    with os.fdopen(os.open(release / RUNTIME_LOCK, flags), "rb") as stream:
        metadata = os.fstat(stream.fileno())
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_size != 0:
            raise DistributionError("运行租约文件须为零字节常规文件")
        try:
            fcntl.flock(stream.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise DistributionError(
                f"InstallationBusy: 请先正常关闭运行中的宿主：{release}"
            ) from error
        yield


def remove_installation(root, prefix, releases):
    """全部代次已确认空闲后，删除清单自身的文件并同步目录项。"""
    for name in LINKS:
        (prefix / "bin" / name).unlink(missing_ok=True)
    (root / "current").unlink(missing_ok=True)
    for release in releases:
        remove_release(release)
    (root / "releases").rmdir()
    # 所有权标记及锁 inode 持续保留，确保并发安装仍共享同一内核锁。
    sync_directory(root)
    sync_directory(prefix / "bin")


def uninstall(prefix):
    """只移除所有权清单中的入口和校验通过的发布文件。"""
    root = prefix / "lib/magumu"
    if not root.exists() and not root.is_symlink():
        return
    with installation_lock(root):
        ownership(root)
        check_links(prefix)
        active_release(root)
        releases = managed_releases(root)
        with ExitStack() as leases:
            for release in releases:
                leases.enter_context(idle_release(release))
            remove_installation(root, prefix, releases)


def main():
    """本地安装和 DESTDIR 暂存共用相同路径与事务规则。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("install", "uninstall"))
    parser.add_argument("--prefix", type=Path, default=Path("/usr/local"))
    parser.add_argument("--destdir", default="")
    parser.add_argument("--release", type=Path)
    arguments = parser.parse_args()
    prefix = install_root(arguments.prefix, arguments.destdir)
    if arguments.command == "uninstall":
        uninstall(prefix)
        return
    if arguments.release is None:
        parser.error("install 需要 --release")
    install(arguments.release, prefix)


if __name__ == "__main__":
    try:
        main()
    except (
        DistributionError,
        OSError,
        ValueError,
        subprocess.SubprocessError,
    ) as error:
        sys.exit(f"DistributionError: {error}")
