"""构建规格与安装清单共享的严格JSON、接口身份及路径边界。"""

import json
import os
import stat
import sys
from pathlib import PurePosixPath

LIMIT = 16 * 1024 * 1024


class DistributionError(Exception):
    """发行规格或受管发布物违反合同。"""


def unique_object(pairs):
    """在JSON边界拒绝重复字段。"""
    result = {}
    for key, value in pairs:
        if key in result:
            raise DistributionError(f"清单字段重复：{key}")
        result[key] = value
    return result


def reject_constant(value):
    raise DistributionError(f"JSON数值常量无效：{value}")


def read_json(path):
    """只从有界常规文件读取严格JSON。"""
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    flags |= getattr(os, "O_NONBLOCK", 0)
    with os.fdopen(os.open(path, flags), "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise DistributionError(f"清单须为常规文件：{path}")
        raw = stream.read(LIMIT + 1)
    if len(raw) > LIMIT:
        raise DistributionError(f"清单超过大小限制：{path}")
    return json.loads(
        raw, object_pairs_hook=unique_object, parse_constant=reject_constant
    )


def relative_path(value):
    """路径须在所有发行平台上保持规范相对身份。"""
    if (
        not isinstance(value, str)
        or not value
        or "\\" in value
        or ":" in value
        or any(ord(c) < 32 for c in value)
    ):
        raise DistributionError(f"清单路径无效：{value!r}")
    path = PurePosixPath(value)
    if path.is_absolute() or any(p in (".", "..") for p in value.split("/")):
        raise DistributionError(f"清单路径越界：{value!r}")
    if str(path) != value:
        raise DistributionError(f"清单路径须规范化：{value!r}")
    return path


def parse_interface(interface):
    """按InterfaceId规则解析名义身份与精确major。"""
    if not isinstance(interface, dict) or set(interface) != {
        "namespace",
        "name",
        "major",
    }:
        raise DistributionError("模块接口身份无效")
    if (
        type(interface["major"]) is not int
        or not 0 < interface["major"] <= 0xFFFFFFFF
    ):
        raise DistributionError("模块接口版本无效")
    for key in ("namespace", "name"):
        text = interface[key]
        if (
            not isinstance(text, str)
            or not text
            or not text.isascii()
            or not all(c.isalnum() or c in "._-" for c in text)
        ):
            raise DistributionError("模块接口名称无效")
    return interface


def library_name(name):
    """按构建宿主平台确定动态模块文件名。"""
    if sys.platform == "win32":
        return name + ".dll"
    if sys.platform == "darwin":
        return "lib" + name + ".dylib"
    return "lib" + name + ".so"
